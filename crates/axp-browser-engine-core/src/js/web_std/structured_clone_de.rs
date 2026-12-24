//! Deserializer for HTML structured clone realm-independent IR.

use std::rc::Rc;

use ecmar::{
    EcmaResult, Handle, HeapKind, JsValue, PropertyAttributes, PropertyDescriptor, PropertyKey, Vm,
};

use crate::js::blob::{BlobData, make_blob_object};
use crate::js::ecmar_rt::{
    alloc_object, define_method, define_readonly_prop, get_this_data, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef, make_dom_exception_obj, make_resolved_promise,
    set_prop, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::streams::make_byte_readable_stream;

use super::helpers::alloc_array_buffer;
use super::structured_clone::{
    MAX_DENSE_SPARSE_ALLOC, SNode, SVal, SerializedValue, call_h, ensure_helpers,
};

pub(super) enum Target {
    Root,
    ObjProp(Handle, PropertyKey),
    ArrDense(Handle, usize),
    ArrExtra(Handle, PropertyKey),
    ErrCause(Handle),
    ImageDataBuf(Handle),
    Pending,
}

pub(super) fn assign_target(
    vm: &mut Vm,
    target: Target,
    v: JsValue,
    root: &mut JsValue,
    gc_pending: &mut Vec<JsValue>,
) -> EcmaResult<()> {
    match target {
        Target::Root => {
            *root = v;
            push_gc_root(vm, v);
        }
        Target::ObjProp(obj, k) => {
            let _ = vm.heap.define_property_key(
                obj,
                k,
                v,
                PropertyDescriptor::data_default(),
                &mut vm.shapes,
            )?;
        }
        Target::ArrDense(arr, idx) => {
            if let Some(mut view) = vm.heap.array_mut(arr)
                && let Some(slot) = view.get_mut(idx)
            {
                *slot = v;
            }
        }
        Target::ArrExtra(arr, k) => {
            let name = vm.shapes.key_name(k).into_owned();
            vm.define_property(arr, &name, v, PropertyAttributes::DATA_DEFAULT)?;
        }
        Target::ErrCause(eh) => {
            vm.define_property(eh, "cause", v, PropertyAttributes::new(true, false, true))?;
        }
        Target::ImageDataBuf(obj) => define_readonly_prop(vm, obj, "data", v)?,
        Target::Pending => {
            push_gc_root(vm, v);
            gc_pending.push(v);
        }
    }
    Ok(())
}

#[inline]
pub(super) fn is_immutable_fast(val: JsValue) -> bool {
    match val.as_handle() {
        None => true,
        Some(h) => matches!(h.kind(), HeapKind::String | HeapKind::BigInt),
    }
}

pub(super) fn alloc_sparse_array(vm: &mut Vm, len: usize) -> EcmaResult<Handle> {
    if len <= MAX_DENSE_SPARSE_ALLOC {
        vm.heap.alloc_array(vec![JsValue::empty(); len])
    } else {
        let h = vm.heap.alloc_array(Vec::new())?;
        set_prop(vm, h, "length", js_num(len as f64))?;
        Ok(h)
    }
}

pub(super) fn build_error_obj(
    vm: &mut Vm,
    helpers: Handle,
    ctor: &'static str,
    name: &str,
    msg: &str,
    stack: Option<&str>,
) -> EcmaResult<JsValue> {
    let err = if ctor == "DOMException" {
        make_dom_exception_obj(vm, name, msg)?
    } else {
        let (cn, mv) = (js_str(vm, ctor)?, js_str(vm, msg)?);
        let e = call_h(vm, helpers, "err", &[cn, mv])?;
        if let Some(eh) = e.as_handle()
            && name != ctor
        {
            let nv = js_str(vm, name)?;
            set_prop(vm, eh, "name", nv)?;
        }
        e
    };
    if let Some(eh) = err.as_handle()
        && let Some(st) = stack
    {
        let stv = js_str(vm, st)?;
        set_prop(vm, eh, "stack", stv)?;
    }
    Ok(err)
}

pub(super) fn make_cloned_blob(
    vm: &mut Vm,
    helpers: Handle,
    bytes: Vec<u8>,
    mime: String,
) -> EcmaResult<Handle> {
    let obj = make_blob_object(bytes, mime, vm)?;
    let tag = js_str(vm, "Blob")?;
    let _ = call_h(vm, helpers, "setTag", &[JsValue::from_handle(obj), tag])?;
    Ok(obj)
}

pub(super) fn make_cloned_file(
    vm: &mut Vm,
    helpers: Handle,
    bytes: Vec<u8>,
    mime_type: String,
    name: &str,
    last_modified: f64,
) -> EcmaResult<Handle> {
    let size = bytes.len() as f64;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        BlobData {
            bytes: Rc::new(bytes),
            mime_type: mime_type.clone(),
        },
    )?;
    let (nv, mv) = (js_str(vm, name)?, js_str(vm, &mime_type)?);
    define_readonly_prop(vm, obj, "name", nv)?;
    define_readonly_prop(vm, obj, "lastModified", js_num(last_modified))?;
    define_readonly_prop(vm, obj, "size", js_num(size))?;
    define_readonly_prop(vm, obj, "type", mv)?;
    define_method(
        vm,
        obj,
        "text",
        Box::new(|vm, this, _| {
            let b = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            let v = js_str(vm, &String::from_utf8_lossy(&b))?;
            make_resolved_promise(vm, v)
        }),
    )?;
    define_method(
        vm,
        obj,
        "arrayBuffer",
        Box::new(|vm, this, _| {
            let b = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            let ab = alloc_array_buffer(vm, b)?;
            make_resolved_promise(vm, JsValue::from_handle(ab))
        }),
    )?;
    define_method(
        vm,
        obj,
        "stream",
        Box::new(|vm, this, _| {
            let b = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            Ok(JsValue::from_handle(make_byte_readable_stream(vm, b)?))
        }),
    )?;
    let tag = js_str(vm, "File")?;
    let _ = call_h(vm, helpers, "setTag", &[JsValue::from_handle(obj), tag])?;
    Ok(obj)
}

pub(super) fn write_obj_props(
    vm: &mut Vm,
    dst: Handle,
    props: Vec<(PropertyKey, JsValue)>,
    push: &mut impl FnMut(JsValue, Target),
) -> EcmaResult<()> {
    if props.iter().all(|(_, v)| is_immutable_fast(*v)) {
        for (k, v) in props {
            let _ = vm.heap.define_property_key(
                dst,
                k,
                v,
                PropertyDescriptor::data_default(),
                &mut vm.shapes,
            )?;
        }
    } else {
        for (k, v) in props.into_iter().rev() {
            push(v, Target::ObjProp(dst, k));
        }
    }
    Ok(())
}

enum DeTask<'a> {
    Val(&'a SVal, Target),
    MapFinish(Handle, usize, Vec<(&'a SVal, &'a SVal)>),
    SetFinish(Handle, usize, Vec<&'a SVal>),
}

struct De<'a> {
    helpers: Handle,
    nodes: &'a [SNode],
    memo: Vec<Option<JsValue>>,
    root: JsValue,
    work: Vec<DeTask<'a>>,
    gc_pending: Vec<JsValue>,
}

impl<'a> De<'a> {
    fn run(&mut self, vm: &mut Vm, root: &'a SVal) -> EcmaResult<JsValue> {
        self.work.push(DeTask::Val(root, Target::Root));
        while let Some(task) = self.work.pop() {
            match task {
                DeTask::Val(sv, target) => {
                    let v = self.de_val(vm, sv)?;
                    assign_target(vm, target, v, &mut self.root, &mut self.gc_pending)?;
                }
                DeTask::MapFinish(mh, idx, entries) => {
                    if idx > 0 {
                        let k = self.gc_pending.pop().unwrap_or_else(js_undef);
                        let v = self.gc_pending.pop().unwrap_or_else(js_undef);
                        let _ = call_h(
                            vm,
                            self.helpers,
                            "mapSet",
                            &[JsValue::from_handle(mh), k, v],
                        )?;
                    }
                    if idx < entries.len() {
                        let (ks, vs) = entries[idx];
                        self.work.push(DeTask::MapFinish(mh, idx + 1, entries));
                        self.work.push(DeTask::Val(ks, Target::Pending));
                        self.work.push(DeTask::Val(vs, Target::Pending));
                    }
                }
                DeTask::SetFinish(sh, idx, entries) => {
                    if idx > 0 {
                        let v = self.gc_pending.pop().unwrap_or_else(js_undef);
                        let _ = call_h(vm, self.helpers, "setAdd", &[JsValue::from_handle(sh), v])?;
                    }
                    if idx < entries.len() {
                        let vs = entries[idx];
                        self.work.push(DeTask::SetFinish(sh, idx + 1, entries));
                        self.work.push(DeTask::Val(vs, Target::Pending));
                    }
                }
            }
        }
        Ok(self.root)
    }

    fn de_val(&mut self, vm: &mut Vm, val: &'a SVal) -> EcmaResult<JsValue> {
        match val {
            SVal::Undef => Ok(js_undef()),
            SVal::Null => Ok(js_null()),
            SVal::Bool(b) => Ok(js_bool(*b)),
            SVal::Num(n) => Ok(js_num(*n)),
            SVal::Str(s) => s.to_js(vm),
            SVal::BigInt(s) => {
                let sv = js_str(vm, s)?;
                call_h(vm, self.helpers, "bigPrim", &[sv])
            }
            SVal::Node(id) => self.de_node(vm, *id),
        }
    }

    fn de_node(&mut self, vm: &mut Vm, id: usize) -> EcmaResult<JsValue> {
        if let Some(v) = self.memo.get(id).and_then(|x| *x) {
            return Ok(v);
        }
        let Some(node) = self.nodes.get(id) else {
            return Ok(js_undef());
        };
        let out = match node {
            SNode::Date(ms) => call_h(vm, self.helpers, "date", &[js_num(*ms)])?,
            SNode::RegExp(s, f) => {
                let (sv, fv) = (js_str(vm, s)?, js_str(vm, f)?);
                call_h(vm, self.helpers, "re", &[sv, fv])?
            }
            SNode::BoxBool(b) => call_h(vm, self.helpers, "bool", &[js_bool(*b)])?,
            SNode::BoxNum(n) => call_h(vm, self.helpers, "num", &[js_num(*n)])?,
            SNode::BoxStr(s) => {
                let sv = s.to_js(vm)?;
                call_h(vm, self.helpers, "str", &[sv])?
            }
            SNode::BoxBigInt(s) => {
                let sv = js_str(vm, s)?;
                call_h(vm, self.helpers, "big", &[sv])?
            }
            SNode::ArrayBuffer(b) => JsValue::from_handle(alloc_array_buffer(vm, b.clone())?),
            SNode::TypedArray(kind, bnode, off, len) => {
                let buf = self.de_node(vm, *bnode)?;
                let name = js_str(vm, kind.ctor_name())?;
                call_h(
                    vm,
                    self.helpers,
                    "ta",
                    &[name, buf, js_num(*off as f64), js_num(*len as f64)],
                )?
            }
            SNode::DataView(bnode, off, blen) => {
                let buf = self.de_node(vm, *bnode)?;
                call_h(
                    vm,
                    self.helpers,
                    "dv",
                    &[buf, js_num(*off as f64), js_num(*blen as f64)],
                )?
            }
            SNode::Blob(b, m) => {
                JsValue::from_handle(make_cloned_blob(vm, self.helpers, b.clone(), m.clone())?)
            }
            SNode::File(b, m, n, lm) => JsValue::from_handle(make_cloned_file(
                vm,
                self.helpers,
                b.clone(),
                m.clone(),
                n,
                *lm,
            )?),
            _ => self.de_container(vm, node)?,
        };
        if let Some(slot) = self.memo.get_mut(id) {
            *slot = Some(out);
        }
        Ok(out)
    }

    fn de_container(&mut self, vm: &mut Vm, node: &'a SNode) -> EcmaResult<JsValue> {
        match node {
            SNode::ImageData(w, h, data) => {
                let obj = alloc_object(vm)?;
                define_readonly_prop(vm, obj, "width", js_num(*w))?;
                define_readonly_prop(vm, obj, "height", js_num(*h))?;
                let out = JsValue::from_handle(obj);
                let tag = js_str(vm, "ImageData")?;
                let _ = call_h(vm, self.helpers, "setTag", &[out, tag])?;
                self.work.push(DeTask::Val(data, Target::ImageDataBuf(obj)));
                Ok(out)
            }
            SNode::Error(ctor, name, msg, stack, cause) => {
                let err = build_error_obj(vm, self.helpers, ctor, name, msg, stack.as_deref())?;
                if let Some(eh) = err.as_handle()
                    && let Some(c) = cause
                {
                    self.work.push(DeTask::Val(c, Target::ErrCause(eh)));
                }
                Ok(err)
            }
            SNode::Array { len, dense, extra } => {
                let arr = alloc_sparse_array(vm, *len)?;
                for (k, v) in extra.iter().rev() {
                    let pk = k.to_property_key(vm);
                    self.work.push(DeTask::Val(v, Target::ArrExtra(arr, pk)));
                }
                for (i, v) in dense.iter().rev() {
                    self.work.push(DeTask::Val(v, Target::ArrDense(arr, *i)));
                }
                Ok(JsValue::from_handle(arr))
            }
            SNode::Map(es) => {
                let out = call_h(vm, self.helpers, "map", &[])?;
                if let Some(mh) = out.as_handle()
                    && !es.is_empty()
                {
                    self.work.push(DeTask::MapFinish(
                        mh,
                        0,
                        es.iter().map(|(k, v)| (k, v)).collect(),
                    ));
                }
                Ok(out)
            }
            SNode::Set(es) => {
                let out = call_h(vm, self.helpers, "set", &[])?;
                if let Some(sh) = out.as_handle()
                    && !es.is_empty()
                {
                    self.work
                        .push(DeTask::SetFinish(sh, 0, es.iter().collect()));
                }
                Ok(out)
            }
            SNode::Object(es) => {
                let obj = alloc_object(vm)?;
                for (k, v) in es.iter().rev() {
                    let pk = k.to_property_key(vm);
                    self.work.push(DeTask::Val(v, Target::ObjProp(obj, pk)));
                }
                Ok(JsValue::from_handle(obj))
            }
            _ => Ok(js_undef()),
        }
    }
}

/// Deserialize a realm-independent [`SerializedValue`] graph into `vm` iteratively.
pub(crate) fn deserialize_value(vm: &mut Vm, serialized: &SerializedValue) -> EcmaResult<JsValue> {
    let helpers = ensure_helpers(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(helpers));
    let mut de = De {
        helpers,
        nodes: &serialized.nodes,
        memo: vec![None; serialized.nodes.len()],
        root: js_undef(),
        work: Vec::new(),
        gc_pending: Vec::new(),
    };
    let out = de.run(vm, &serialized.root);
    restore_gc_roots(vm, mark);
    out
}
