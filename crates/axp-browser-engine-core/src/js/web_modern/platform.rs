use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    dom_exception, get_prop, get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_null, js_num, js_str, js_undef, make_resolved_promise,
    pin_internal_gc_root, set_prop, set_vm_data, type_error,
};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::storage_engine::{OpfsDirectory, OpfsRoot, OpfsSyncAccessHandle};

use super::install::{extract_bytes_from_val, is_callable};

const MAX_BC_LISTENERS: usize = 128;

#[derive(Default)]
pub(super) struct CookieStoreState {
    cookies: BTreeMap<String, String>,
    pub(super) storage_access_granted: bool,
    pub(super) cross_origin_isolated: bool,
}

#[derive(Default)]
pub(super) struct BroadcastRegistry {
    channels: HashMap<(String, String), Vec<Handle>>,
    pending: Vec<(Handle, JsValue)>,
}

impl HostData for BroadcastRegistry {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for list in self.channels.values() {
            for &h in list {
                visitor(JsValue::from_handle(h));
            }
        }
        for &(peer, data) in &self.pending {
            visitor(JsValue::from_handle(peer));
            visitor(data);
        }
    }
}

#[derive(Clone, Copy)]
struct BroadcastRegistryRoot(Handle);

pub(super) fn install_broadcast_registry(vm: &mut Vm) -> EcmaResult<()> {
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(BroadcastRegistry::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, BroadcastRegistryRoot(holder));
    Ok(())
}

fn broadcast_registry_root(vm: &Vm) -> Option<Handle> {
    get_vm_data::<BroadcastRegistryRoot>(vm).map(|r| r.0)
}

fn register_broadcast_channel(vm: &mut Vm, key: (String, String), obj: Handle) {
    if let Some(root) = broadcast_registry_root(vm)
        && let Some(reg) = vm.host_data_mut::<BroadcastRegistry>(root)
    {
        reg.channels.entry(key).or_default().push(obj);
    }
}

fn unregister_broadcast_channel(vm: &mut Vm, key: &(String, String), obj: Handle) {
    if let Some(root) = broadcast_registry_root(vm)
        && let Some(reg) = vm.host_data_mut::<BroadcastRegistry>(root)
        && let Some(list) = reg.channels.get_mut(key)
    {
        list.retain(|&ch| ch != obj);
    }
}

pub(super) struct OpfsStateHolder(pub(super) OpfsRoot);

fn read_name_arg(vm: &mut Vm, val: JsValue) -> String {
    if let Some(h) = val.as_handle()
        && h.kind() == HeapKind::Object
        && let Ok(n) = get_prop(vm, h, "name")
        && !n.is_undefined()
    {
        return vm.format_value(n);
    }
    vm.format_value(val)
}

fn make_cookie_obj(vm: &mut Vm, name: &str, value: &str) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let (n, v) = (js_str(vm, name)?, js_str(vm, value)?);
    set_prop(vm, obj, "name", n)?;
    set_prop(vm, obj, "value", v)?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn install_cookie_store(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let cs = alloc_object(vm)?;
    define_method(
        vm,
        cs,
        "get",
        Box::new(|vm, _, args| {
            let name = read_name_arg(vm, arg(args, 0));
            let val =
                get_vm_data::<CookieStoreState>(vm).and_then(|s| s.cookies.get(&name).cloned());
            let out = match val {
                Some(v) => make_cookie_obj(vm, &name, &v)?,
                None => js_null(),
            };
            make_resolved_promise(vm, out)
        }),
    )?;
    define_method(
        vm,
        cs,
        "getAll",
        Box::new(|vm, _, args| {
            let filter = (!arg(args, 0).is_undefined()).then(|| read_name_arg(vm, arg(args, 0)));
            let list: Vec<_> = get_vm_data::<CookieStoreState>(vm)
                .map(|s| {
                    s.cookies
                        .iter()
                        .filter(|(k, _)| filter.as_ref().is_none_or(|f| f == *k))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let mut vals = Vec::with_capacity(list.len());
            for (k, v) in list {
                vals.push(make_cookie_obj(vm, &k, &v)?);
            }
            let arr = alloc_array(vm, vals)?;
            make_resolved_promise(vm, JsValue::from_handle(arr))
        }),
    )?;
    define_method(
        vm,
        cs,
        "set",
        Box::new(|vm, _, args| {
            let (k, v) = if let Some(h) = arg(args, 0).as_handle()
                && h.kind() == HeapKind::Object
            {
                (
                    get_prop(vm, h, "name")
                        .map(|x| vm.format_value(x))
                        .unwrap_or_default(),
                    get_prop(vm, h, "value")
                        .map(|x| vm.format_value(x))
                        .unwrap_or_default(),
                )
            } else {
                (arg_str(vm, args, 0), arg_str(vm, args, 1))
            };
            if let Some(s) = get_vm_data_mut::<CookieStoreState>(vm) {
                s.cookies.insert(k, v);
            }
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    define_method(
        vm,
        cs,
        "delete",
        Box::new(|vm, _, args| {
            let name = read_name_arg(vm, arg(args, 0));
            if let Some(s) = get_vm_data_mut::<CookieStoreState>(vm) {
                s.cookies.remove(&name);
            }
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    define_readonly_prop(vm, window, "cookieStore", JsValue::from_handle(cs))?;
    vm.set_global("cookieStore", JsValue::from_handle(cs));
    Ok(())
}

pub(super) fn reporting_observer_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if !is_callable(arg(args, 0)) {
        return Err(type_error("ReportingObserver requires a callback"));
    }
    let obj = alloc_object(vm)?;
    define_method(vm, obj, "observe", Box::new(|_, _, _| Ok(js_undef())))?;
    define_method(vm, obj, "disconnect", Box::new(|_, _, _| Ok(js_undef())))?;
    define_method(
        vm,
        obj,
        "takeRecords",
        Box::new(|vm, _, _| Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?))),
    )?;
    Ok(JsValue::from_handle(obj))
}

struct BcData {
    doc_id: Option<u32>,
    origin_key: String,
    name: String,
    closed: Cell<bool>,
    onmessage: RefCell<Option<JsValue>>,
    listeners: RefCell<Vec<JsValue>>,
}

impl HostData for BcData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(onmessage) = self.onmessage.try_borrow()
            && let Some(cb) = *onmessage
        {
            visitor(cb);
        }
        if let Ok(listeners) = self.listeners.try_borrow() {
            for &cb in listeners.iter() {
                visitor(cb);
            }
        }
    }
}

pub(super) fn broadcast_channel_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let origin_key = crate::js::dom_bridge::with_bridge(vm, |state| {
        if state.active_doc_is_opaque() {
            format!("opaque:{:?}", state.active_doc)
        } else {
            state.active_document_origin()
        }
    })
    .unwrap_or_else(|_| "standalone".to_owned());
    let name_v = js_str(vm, &name)?;
    let doc_id = active_doc_id(vm);
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        BcData {
            doc_id,
            origin_key: origin_key.clone(),
            name: name.clone(),
            closed: Cell::new(false),
            onmessage: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
        },
    )?;
    define_readonly_prop(vm, obj, "name", name_v)?;
    define_accessor(
        vm,
        obj,
        "onmessage",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<BcData>(vm, this)
                .ok_or_else(|| type_error("invalid BroadcastChannel"))?
                .onmessage
                .borrow()
                .unwrap_or_else(js_null))
        })),
        Some(Box::new(|vm, this, args| {
            let v = arg(args, 0);
            let next = is_callable(v).then_some(v);
            let d = get_this_data_mut::<BcData>(vm, this)
                .ok_or_else(|| type_error("invalid BroadcastChannel"))?;
            *d.onmessage.borrow_mut() = next;
            Ok(v)
        })),
    )?;
    define_method(vm, obj, "postMessage", Box::new(bc_post_message))?;
    define_method(
        vm,
        obj,
        "close",
        Box::new(|vm, this, _| {
            if let Some(h) = this.as_handle()
                && let Some(key) = vm.host_data::<BcData>(h).map(|d| {
                    d.closed.set(true);
                    (d.origin_key.clone(), d.name.clone())
                })
            {
                unregister_broadcast_channel(vm, &key, h);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        obj,
        "addEventListener",
        Box::new(|vm, this, args| {
            let cb = arg(args, 1);
            if arg_str(vm, args, 0) == "message"
                && is_callable(cb)
                && let Some(d) = get_this_data_mut::<BcData>(vm, this)
            {
                let mut l = d.listeners.borrow_mut();
                if l.len() < MAX_BC_LISTENERS {
                    l.push(cb);
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        obj,
        "removeEventListener",
        Box::new(|vm, this, args| {
            let cb = arg(args, 1);
            if let Some(d) = get_this_data_mut::<BcData>(vm, this) {
                d.listeners.borrow_mut().retain(|c| *c != cb);
            }
            Ok(js_undef())
        }),
    )?;
    register_broadcast_channel(vm, (origin_key, name), obj);
    Ok(JsValue::from_handle(obj))
}

fn deliver_next_bc_message(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = broadcast_registry_root(vm)
        .and_then(|root| vm.host_data_mut::<BroadcastRegistry>(root))
        .and_then(|r| {
            if r.pending.is_empty() {
                None
            } else {
                Some(r.pending.remove(0))
            }
        });
    let Some((peer, data)) = next else {
        return Ok(js_undef());
    };
    let Some((false, doc_id, onmsg, listeners)) = vm.host_data::<BcData>(peer).map(|d| {
        (
            d.closed.get(),
            d.doc_id,
            *d.onmessage.borrow(),
            d.listeners.borrow().clone(),
        )
    }) else {
        return Ok(js_undef());
    };
    let ev = alloc_object(vm)?;
    let kind = js_str(vm, "message")?;
    set_prop(vm, ev, "type", kind)?;
    set_prop(vm, ev, "data", data)?;
    set_prop(vm, ev, "target", JsValue::from_handle(peer))?;
    let ev_v = JsValue::from_handle(ev);
    if let Some(cb) = onmsg {
        let _ = call_in_doc(vm, doc_id, cb, JsValue::from_handle(peer), &[ev_v])?;
    }
    for cb in listeners {
        let _ = call_in_doc(vm, doc_id, cb, JsValue::from_handle(peer), &[ev_v])?;
    }
    Ok(js_undef())
}

fn bc_post_message(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let sender = this
        .as_handle()
        .ok_or_else(|| type_error("invalid BroadcastChannel"))?;
    let key = {
        let d = vm
            .host_data::<BcData>(sender)
            .ok_or_else(|| type_error("invalid BroadcastChannel"))?;
        if d.closed.get() {
            return Err(dom_exception(
                "InvalidStateError",
                "BroadcastChannel is closed",
            ));
        }
        (d.origin_key.clone(), d.name.clone())
    };
    let peers: Vec<Handle> = broadcast_registry_root(vm)
        .and_then(|root| vm.host_data::<BroadcastRegistry>(root))
        .and_then(|r| r.channels.get(&key))
        .map(|l| l.iter().copied().filter(|&h| h != sender).collect())
        .unwrap_or_default();
    let data = arg(args, 0);
    for peer in peers {
        if let Some(root) = broadcast_registry_root(vm)
            && let Some(reg) = vm.host_data_mut::<BroadcastRegistry>(root)
        {
            reg.pending.push((peer, data));
        }
        let cb = vm.alloc_host_method(Box::new(deliver_next_bc_message))?;
        crate::js::web_apis::push_zero_delay_task(vm, cb, None)?;
    }
    Ok(js_undef())
}

struct OpfsDirData(OpfsDirectory);
struct OpfsFileHandleData {
    dir: OpfsDirectory,
    name: String,
}
struct OpfsSyncData(RefCell<OpfsSyncAccessHandle>);

impl HostData for OpfsDirData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl HostData for OpfsFileHandleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl HostData for OpfsSyncData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_navigator_storage(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav = match get_prop(vm, window, "navigator")
        .ok()
        .and_then(|v| v.as_handle())
    {
        Some(h) if h.kind() == HeapKind::Object => h,
        _ => {
            let h = alloc_object(vm)?;
            set_prop(vm, window, "navigator", JsValue::from_handle(h))?;
            vm.set_global("navigator", JsValue::from_handle(h));
            h
        }
    };
    let storage = alloc_object(vm)?;
    define_method(
        vm,
        storage,
        "getDirectory",
        Box::new(|vm, _, _| {
            let root = get_vm_data::<OpfsStateHolder>(vm)
                .ok_or_else(|| type_error("OPFS not initialized"))?
                .0
                .root_directory();
            let obj = make_opfs_dir_obj(vm, root, String::new())?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }),
    )?;
    set_prop(vm, nav, "storage", JsValue::from_handle(storage))?;
    Ok(())
}

fn make_opfs_dir_obj(vm: &mut Vm, dir: OpfsDirectory, name: String) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), OpfsDirData(dir))?;
    let (n, k) = (js_str(vm, &name)?, js_str(vm, "directory")?);
    define_readonly_prop(vm, obj, "name", n)?;
    define_readonly_prop(vm, obj, "kind", k)?;
    define_method(
        vm,
        obj,
        "getDirectoryHandle",
        Box::new(|vm, this, args| {
            let name = arg_str(vm, args, 0);
            let create = arg(args, 1)
                .as_handle()
                .and_then(|o| get_prop(vm, o, "create").ok())
                .is_some_and(|v| vm.is_truthy(v));
            let child = get_this_data::<OpfsDirData>(vm, this)
                .ok_or_else(|| type_error("invalid dir handle"))?
                .0
                .get_directory_handle(&name, create)
                .map_err(|e| dom_exception("NotFoundError", &e.to_string()))?;
            let obj = make_opfs_dir_obj(vm, child, name)?;
            make_resolved_promise(vm, JsValue::from_handle(obj))
        }),
    )?;
    define_method(
        vm,
        obj,
        "getFileHandle",
        Box::new(|vm, this, args| {
            let name = arg_str(vm, args, 0);
            let create = arg(args, 1)
                .as_handle()
                .and_then(|o| get_prop(vm, o, "create").ok())
                .is_some_and(|v| vm.is_truthy(v));
            let dir = get_this_data::<OpfsDirData>(vm, this)
                .ok_or_else(|| type_error("invalid dir handle"))?
                .0
                .clone();
            let _ = dir
                .get_file_handle(&name, create)
                .map_err(|e| dom_exception("NotFoundError", &e.to_string()))?;
            let fh = install_host_data_object(
                vm,
                vm.object_proto(),
                OpfsFileHandleData {
                    dir,
                    name: name.clone(),
                },
            )?;
            let (n, k) = (js_str(vm, &name)?, js_str(vm, "file")?);
            define_readonly_prop(vm, fh, "name", n)?;
            define_readonly_prop(vm, fh, "kind", k)?;
            define_method(vm, fh, "createSyncAccessHandle", Box::new(opfs_create_sync))?;
            make_resolved_promise(vm, JsValue::from_handle(fh))
        }),
    )?;
    define_method(
        vm,
        obj,
        "removeEntry",
        Box::new(|vm, this, args| {
            let rec = arg(args, 1)
                .as_handle()
                .and_then(|o| get_prop(vm, o, "recursive").ok())
                .is_some_and(|v| vm.is_truthy(v));
            get_this_data::<OpfsDirData>(vm, this)
                .ok_or_else(|| type_error("invalid dir handle"))?
                .0
                .remove_entry(&arg_str(vm, args, 0), rec)
                .map_err(|e| dom_exception("NotFoundError", &e.to_string()))?;
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    Ok(obj)
}

fn opfs_create_sync(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (dir, name) = {
        let d = get_this_data::<OpfsFileHandleData>(vm, this)
            .ok_or_else(|| type_error("invalid file handle"))?;
        (d.dir.clone(), d.name.clone())
    };
    let h = dir
        .get_file_handle(&name, false)
        .map_err(|e| dom_exception("NotFoundError", &e.to_string()))?;
    let obj = install_host_data_object(vm, vm.object_proto(), OpfsSyncData(RefCell::new(h)))?;
    define_method(vm, obj, "read", Box::new(opfs_sync_read))?;
    define_method(
        vm,
        obj,
        "write",
        Box::new(|vm, this, args| {
            let off = arg(args, 1)
                .as_handle()
                .and_then(|o| get_prop(vm, o, "at").ok())
                .map(|v| vm.to_number(v).max(0.0) as u64)
                .unwrap_or(0);
            let bytes = extract_bytes_from_val(vm, arg(args, 0))
                .ok_or_else(|| type_error("write requires BufferSource"))?;
            let n = get_this_data::<OpfsSyncData>(vm, this)
                .ok_or_else(|| type_error("invalid sync handle"))?
                .0
                .borrow_mut()
                .write(&bytes, off)
                .map_err(|e| dom_exception("QuotaExceededError", &e.to_string()))?;
            Ok(js_num(n as f64))
        }),
    )?;
    define_method(
        vm,
        obj,
        "truncate",
        Box::new(|vm, this, args| {
            get_this_data::<OpfsSyncData>(vm, this)
                .ok_or_else(|| type_error("invalid sync handle"))?
                .0
                .borrow_mut()
                .truncate(vm.to_number(arg(args, 0)).max(0.0) as u64)
                .map_err(|e| dom_exception("QuotaExceededError", &e.to_string()))?;
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        obj,
        "getSize",
        Box::new(|vm, this, _| {
            let sz = get_this_data::<OpfsSyncData>(vm, this)
                .ok_or_else(|| type_error("invalid sync handle"))?
                .0
                .borrow()
                .get_size()
                .map_err(|e| dom_exception("InvalidStateError", &e.to_string()))?;
            Ok(js_num(sz as f64))
        }),
    )?;
    define_method(
        vm,
        obj,
        "flush",
        Box::new(|vm, this, _| {
            get_this_data::<OpfsSyncData>(vm, this)
                .ok_or_else(|| type_error("invalid sync handle"))?
                .0
                .borrow_mut()
                .flush()
                .map_err(|e| dom_exception("InvalidStateError", &e.to_string()))?;
            Ok(js_undef())
        }),
    )?;
    define_method(vm, obj, "close", Box::new(|_, _, _| Ok(js_undef())))?;
    make_resolved_promise(vm, JsValue::from_handle(obj))
}

fn opfs_sync_read(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let off = arg(args, 1)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "at").ok())
        .map(|v| vm.to_number(v).max(0.0) as u64)
        .unwrap_or(0);
    let dst_h = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("read requires TypedArray"))?;
    let (buf_h, boff, len) = match vm.heap.typed_array(dst_h) {
        Some(ta) => (
            ta.buffer,
            ta.byte_offset,
            ta.length.saturating_mul(ta.kind.byte_width()),
        ),
        None => return Err(type_error("read requires TypedArray")),
    };
    let mut tmp = vec![0u8; len];
    let n = get_this_data::<OpfsSyncData>(vm, this)
        .ok_or_else(|| type_error("invalid sync handle"))?
        .0
        .borrow()
        .read(&mut tmp, off)
        .map_err(|e| dom_exception("InvalidStateError", &e.to_string()))?;
    if let Some(buf) = vm.heap.buffer_bytes_mut(buf_h)
        && let Some(dst) = buf.get_mut(boff..boff + n)
    {
        dst.copy_from_slice(&tmp[..n]);
    }
    Ok(js_num(n as f64))
}
