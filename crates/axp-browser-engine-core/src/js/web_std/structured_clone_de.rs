//! Deserializer and builtin reconstruction half of HTML structured clone.

use std::rc::Rc;

use ecmar::{EcmaResult, Handle, JsValue, PropertyAttributes, Vm};

use crate::js::blob::{BlobData, make_blob_object};
use crate::js::ecmar_rt::{
    alloc_object, define_method, define_readonly_prop, get_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, make_dom_exception_obj,
    make_resolved_promise, set_prop, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::streams::make_byte_readable_stream;

use super::helpers::alloc_array_buffer;
use super::structured_clone::{
    SNode, SVal, SerializedValue, call_h, ensure_helpers, serialize_for_transfer, ta_ctor_name,
};

const MAX_DENSE_SPARSE_ALLOC: usize = 1_000_000;

struct De<'a> {
    helpers: Handle,
    nodes: &'a [SNode],
    memo: Vec<Option<JsValue>>,
}

impl<'a> De<'a> {
    fn de_val(&mut self, vm: &mut Vm, val: &SVal) -> EcmaResult<JsValue> {
        match val {
            SVal::Undef => Ok(js_undef()),
            SVal::Null => Ok(js_null()),
            SVal::Bool(b) => Ok(js_bool(*b)),
            SVal::Num(n) => Ok(js_num(*n)),
            SVal::Str(s) => js_str(vm, s),
            SVal::BigInt(s) => {
                let sv = js_str(vm, s)?;
                call_h(vm, self.helpers, "bigPrim", &[sv])
            }
            SVal::Node(id) => self.de_node(vm, *id),
        }
    }

    fn cache(&mut self, id: usize, v: JsValue) -> JsValue {
        if let Some(slot) = self.memo.get_mut(id) {
            *slot = Some(v);
        }
        v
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
                let sv = js_str(vm, s)?;
                call_h(vm, self.helpers, "str", &[sv])?
            }
            SNode::BoxBigInt(s) => {
                let sv = js_str(vm, s)?;
                call_h(vm, self.helpers, "big", &[sv])?
            }
            SNode::ArrayBuffer(b) => JsValue::from_handle(alloc_array_buffer(vm, b.clone())?),
            SNode::TypedArray(kind, bnode, off, len) => {
                let buf = self.de_node(vm, *bnode)?;
                let name = js_str(vm, ta_ctor_name(*kind))?;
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
                let v = JsValue::from_handle(make_blob_object(b.clone(), m.clone(), vm)?);
                let tag = js_str(vm, "Blob")?;
                let _ = call_h(vm, self.helpers, "setTag", &[v, tag])?;
                v
            }
            SNode::File(b, m, n, lm) => JsValue::from_handle(make_cloned_file(
                vm,
                self.helpers,
                b.clone(),
                m.clone(),
                n,
                *lm,
            )?),
            SNode::ImageData(w, h, data) => return self.de_image_data(vm, id, *w, *h, data),
            SNode::Error(k, n, m, st, c) => {
                return self.de_error(vm, id, k, n, m, st.as_deref(), c.as_ref());
            }
            SNode::Array(len, es) => return self.de_array(vm, id, *len, es),
            SNode::Map(es) => return self.de_map(vm, id, es),
            SNode::Set(es) => return self.de_set(vm, id, es),
            SNode::Object(es) => return self.de_obj(vm, id, es),
        };
        Ok(self.cache(id, out))
    }

    fn de_image_data(
        &mut self,
        vm: &mut Vm,
        id: usize,
        w: f64,
        h: f64,
        data: &SVal,
    ) -> EcmaResult<JsValue> {
        let obj = alloc_object(vm)?;
        let out = self.cache(id, JsValue::from_handle(obj));
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let res = (|| -> EcmaResult<()> {
            let dv = self.de_val(vm, data)?;
            define_readonly_prop(vm, obj, "width", js_num(w))?;
            define_readonly_prop(vm, obj, "height", js_num(h))?;
            define_readonly_prop(vm, obj, "data", dv)?;
            let tag = js_str(vm, "ImageData")?;
            let _ = call_h(vm, self.helpers, "setTag", &[out, tag])?;
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn de_error(
        &mut self,
        vm: &mut Vm,
        id: usize,
        ctor: &'static str,
        name: &str,
        msg: &str,
        stack: Option<&str>,
        cause: Option<&SVal>,
    ) -> EcmaResult<JsValue> {
        let err = if ctor == "DOMException" {
            make_dom_exception_obj(vm, name, msg)?
        } else {
            let (cn, mv) = (js_str(vm, ctor)?, js_str(vm, msg)?);
            let e = call_h(vm, self.helpers, "err", &[cn, mv])?;
            if let Some(eh) = e.as_handle()
                && name != ctor
            {
                let nv = js_str(vm, name)?;
                set_prop(vm, eh, "name", nv)?;
            }
            e
        };
        let out = self.cache(id, err);
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let res = (|| -> EcmaResult<()> {
            if let Some(eh) = out.as_handle() {
                if let Some(st) = stack {
                    let stv = js_str(vm, st)?;
                    set_prop(vm, eh, "stack", stv)?;
                }
                if let Some(c) = cause {
                    let cv = self.de_val(vm, c)?;
                    vm.define_property(
                        eh,
                        "cause",
                        cv,
                        PropertyAttributes::new(true, false, true),
                    )?;
                }
            }
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
        Ok(out)
    }

    fn de_array(
        &mut self,
        vm: &mut Vm,
        id: usize,
        len: usize,
        es: &[(usize, SVal)],
    ) -> EcmaResult<JsValue> {
        let arr = if len <= MAX_DENSE_SPARSE_ALLOC {
            vm.heap.alloc_array(vec![JsValue::empty(); len])?
        } else {
            let h = vm.heap.alloc_array(Vec::new())?;
            set_prop(vm, h, "length", js_num(len as f64))?;
            h
        };
        let out = self.cache(id, JsValue::from_handle(arr));
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let res = es.iter().try_for_each(|(i, v)| {
            let cv = self.de_val(vm, v)?;
            set_prop(vm, arr, &i.to_string(), cv)
        });
        restore_gc_roots(vm, mark);
        res?;
        Ok(out)
    }

    fn de_map(&mut self, vm: &mut Vm, id: usize, es: &[(SVal, SVal)]) -> EcmaResult<JsValue> {
        let out = self.cache(id, call_h(vm, self.helpers, "map", &[])?);
        let Some(mh) = out.as_handle() else {
            return Ok(out);
        };
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let set_fn = get_prop(vm, mh, "set")?;
        push_gc_root(vm, set_fn);
        let res = es.iter().try_for_each(|(k, v)| {
            let ck = self.de_val(vm, k)?;
            let m2 = save_gc_roots(vm);
            push_gc_root(vm, ck);
            let cv = self.de_val(vm, v)?;
            restore_gc_roots(vm, m2);
            vm.call_value(set_fn, out, &[ck, cv]).map(|_| ())
        });
        restore_gc_roots(vm, mark);
        res.map(|()| out)
    }

    fn de_set(&mut self, vm: &mut Vm, id: usize, es: &[SVal]) -> EcmaResult<JsValue> {
        let out = self.cache(id, call_h(vm, self.helpers, "set", &[])?);
        let Some(sh) = out.as_handle() else {
            return Ok(out);
        };
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let add_fn = get_prop(vm, sh, "add")?;
        push_gc_root(vm, add_fn);
        let res = es.iter().try_for_each(|v| {
            let cv = self.de_val(vm, v)?;
            vm.call_value(add_fn, out, &[cv]).map(|_| ())
        });
        restore_gc_roots(vm, mark);
        res.map(|()| out)
    }

    fn de_obj(&mut self, vm: &mut Vm, id: usize, es: &[(String, SVal)]) -> EcmaResult<JsValue> {
        let obj = alloc_object(vm)?;
        let out = self.cache(id, JsValue::from_handle(obj));
        let mark = save_gc_roots(vm);
        push_gc_root(vm, out);
        let res = es.iter().try_for_each(|(k, v)| {
            let cv = self.de_val(vm, v)?;
            set_prop(vm, obj, k, cv)
        });
        restore_gc_roots(vm, mark);
        res?;
        Ok(out)
    }
}

fn make_cloned_file(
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

/// Deserialize a realm-independent [`SerializedValue`] graph into `vm`.
pub(crate) fn deserialize_value(vm: &mut Vm, serialized: &SerializedValue) -> EcmaResult<JsValue> {
    let helpers = ensure_helpers(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(helpers));
    let mut de = De {
        helpers,
        nodes: &serialized.nodes,
        memo: vec![None; serialized.nodes.len()],
    };
    let out = de.de_val(vm, &serialized.root);
    restore_gc_roots(vm, mark);
    out
}

/// Perform HTML structured clone of `val`, applying `transfer_val` (if provided).
pub(crate) fn structured_clone_with_transfer(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<JsValue> {
    let serialized = serialize_for_transfer(vm, val, transfer_val)?;
    deserialize_value(vm, &serialized)
}
