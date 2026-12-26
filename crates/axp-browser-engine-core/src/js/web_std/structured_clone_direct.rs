//! Fast direct same-realm iterative cloner for HTML structured clone.

use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, PropertyKey, Vm};

use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    alloc_object, define_readonly_prop, get_prop, js_bool, js_num, js_str, js_undef,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

use super::channel::{alloc_message_port, complete_port_transfer, is_message_port};
use super::helpers::alloc_array_buffer;
use super::structured_clone::{
    BrandKind, MAX_DENSE_SPARSE_ALLOC, call_h, clone_err, detect_error_kind, ensure_helpers,
    inspect_brand, is_non_cloneable_global, parse_transfer_list, read_array_extras,
    read_own_enumerable_props,
};
use super::structured_clone_de::{
    Target, alloc_sparse_array, assign_target, build_error_obj, is_immutable_fast,
    make_cloned_blob, make_cloned_file, write_obj_props,
};

enum CloneTask {
    Val(JsValue, Target),
    MapFinish(Handle, usize, Vec<(JsValue, JsValue)>),
    SetFinish(Handle, usize, Vec<JsValue>),
}

struct DirectCloner {
    helpers: Handle,
    obj_proto: Option<Handle>,
    memo: HashMap<Handle, Handle>,
    transfer_ports: HashSet<Handle>,
    transfer_streams: HashSet<Handle>,
    root: JsValue,
    work: Vec<CloneTask>,
    gc_pending: Vec<JsValue>,
}

impl DirectCloner {
    fn run(&mut self, vm: &mut Vm, root_val: JsValue) -> EcmaResult<JsValue> {
        if is_immutable_fast(root_val) {
            return Ok(root_val);
        }
        self.work.push(CloneTask::Val(root_val, Target::Root));
        while let Some(task) = self.work.pop() {
            match task {
                CloneTask::Val(src, target) => {
                    let dst = self.clone_value(vm, src)?;
                    assign_target(vm, target, dst, &mut self.root, &mut self.gc_pending)?;
                }
                CloneTask::MapFinish(mh, idx, entries) => {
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
                        self.work.push(CloneTask::MapFinish(mh, idx + 1, entries));
                        self.work.push(CloneTask::Val(ks, Target::Pending));
                        self.work.push(CloneTask::Val(vs, Target::Pending));
                    }
                }
                CloneTask::SetFinish(sh, idx, entries) => {
                    if idx > 0 {
                        let v = self.gc_pending.pop().unwrap_or_else(js_undef);
                        let _ = call_h(vm, self.helpers, "setAdd", &[JsValue::from_handle(sh), v])?;
                    }
                    if idx < entries.len() {
                        let vs = entries[idx];
                        self.work.push(CloneTask::SetFinish(sh, idx + 1, entries));
                        self.work.push(CloneTask::Val(vs, Target::Pending));
                    }
                }
            }
        }
        Ok(self.root)
    }

    fn clone_value(&mut self, vm: &mut Vm, val: JsValue) -> EcmaResult<JsValue> {
        if is_immutable_fast(val) {
            return Ok(val);
        }
        let Some(h) = val.as_handle() else {
            return Ok(val);
        };
        if let Some(&dst) = self.memo.get(&h) {
            return Ok(JsValue::from_handle(dst));
        }
        let dst = match h.kind() {
            HeapKind::ArrayBuffer => self.clone_ab(vm, h)?,
            HeapKind::TypedArray => self.clone_ta(vm, h)?,
            HeapKind::DataView => self.clone_dv(vm, h)?,
            HeapKind::RegExp => {
                let Some((s, f)) = vm
                    .heap
                    .regexp(h)
                    .map(|r| (r.source.clone(), r.flags.clone()))
                else {
                    return Err(clone_err(vm, "Value could not be cloned."));
                };
                let (sv, fv) = (js_str(vm, &s)?, js_str(vm, &f)?);
                call_h(vm, self.helpers, "re", &[sv, fv])?
                    .as_handle()
                    .ok_or_else(|| clone_err(vm, "Value could not be cloned."))?
            }
            HeapKind::Map => {
                let es: Vec<(JsValue, JsValue)> = vm
                    .heap
                    .map(h)
                    .map(|m| m.entries.iter().copied().collect())
                    .unwrap_or_default();
                let mh = call_h(vm, self.helpers, "map", &[])?
                    .as_handle()
                    .ok_or_else(|| clone_err(vm, "Value could not be cloned."))?;
                if !es.is_empty() {
                    self.work.push(CloneTask::MapFinish(mh, 0, es));
                }
                mh
            }
            HeapKind::Set => {
                let es: Vec<JsValue> = match vm.heap.cell(h) {
                    Some(ecmar::heap::CellRef::Set(s)) => s.entries.iter().copied().collect(),
                    _ => Vec::new(),
                };
                let sh = call_h(vm, self.helpers, "set", &[])?
                    .as_handle()
                    .ok_or_else(|| clone_err(vm, "Value could not be cloned."))?;
                if !es.is_empty() {
                    self.work.push(CloneTask::SetFinish(sh, 0, es));
                }
                sh
            }
            HeapKind::Array => self.clone_array(vm, h)?,
            HeapKind::Object => self.clone_object(vm, h, val)?,
            HeapKind::Symbol => return Err(clone_err(vm, "Symbol could not be cloned.")),
            _ => return Err(clone_err(vm, "Value could not be cloned.")),
        };
        self.memo.insert(h, dst);
        Ok(JsValue::from_handle(dst))
    }

    fn clone_ab(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Handle> {
        if let Some(&dst) = self.memo.get(&h) {
            return Ok(dst);
        }
        let Some(ab) = vm.heap.array_buffer(h) else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        if ab.detached {
            return Err(clone_err(vm, "Cannot clone a detached ArrayBuffer."));
        }
        let dst = alloc_array_buffer(vm, ab.data.clone())?;
        self.memo.insert(h, dst);
        Ok(dst)
    }

    fn clone_ta(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Handle> {
        let Some((k, buf, off, len, auto)) = vm
            .heap
            .typed_array(h)
            .map(|t| (t.kind, t.buffer, t.byte_offset, t.length, t.auto_length))
        else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        let dst_buf = self.clone_ab(vm, buf)?;
        let rlen = if auto {
            vm.heap
                .buffer_bytes(buf)
                .map_or(0, <[u8]>::len)
                .saturating_sub(off)
                / k.byte_width()
        } else {
            len
        };
        let name = js_str(vm, k.ctor_name())?;
        call_h(
            vm,
            self.helpers,
            "ta",
            &[
                name,
                JsValue::from_handle(dst_buf),
                js_num(off as f64),
                js_num(rlen as f64),
            ],
        )?
        .as_handle()
        .ok_or_else(|| clone_err(vm, "Value could not be cloned."))
    }

    fn clone_dv(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Handle> {
        let Some((buf, off, blen, auto)) = vm
            .heap
            .data_view(h)
            .map(|d| (d.buffer, d.byte_offset, d.byte_length, d.auto_length))
        else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        let dst_buf = self.clone_ab(vm, buf)?;
        let rlen = if auto {
            vm.heap
                .buffer_bytes(buf)
                .map_or(0, <[u8]>::len)
                .saturating_sub(off)
        } else {
            blen
        };
        call_h(
            vm,
            self.helpers,
            "dv",
            &[
                JsValue::from_handle(dst_buf),
                js_num(off as f64),
                js_num(rlen as f64),
            ],
        )?
        .as_handle()
        .ok_or_else(|| clone_err(vm, "Value could not be cloned."))
    }

    fn clone_array(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Handle> {
        let items: Vec<JsValue> = vm.heap.array(h).map(|a| a.to_vec()).unwrap_or_default();
        let (len, extras) = read_array_extras(vm, h, items.len())?;
        let dst = alloc_sparse_array(vm, len)?;
        for (k, v) in extras.into_iter().rev() {
            self.work.push(CloneTask::Val(v, Target::ArrExtra(dst, k)));
        }
        if items.len() <= MAX_DENSE_SPARSE_ALLOC {
            if let Some(mut view) = vm.heap.array_mut(dst) {
                for (i, &it) in items.iter().enumerate() {
                    if !it.is_empty()
                        && is_immutable_fast(it)
                        && let Some(s) = view.get_mut(i)
                    {
                        *s = it;
                    }
                }
            }
            for (i, it) in items.into_iter().enumerate().rev() {
                if !it.is_empty() && !is_immutable_fast(it) {
                    self.work.push(CloneTask::Val(it, Target::ArrDense(dst, i)));
                }
            }
        }
        Ok(dst)
    }

    fn clone_plain_fast(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Option<Handle>> {
        let props: Option<Vec<(PropertyKey, JsValue)>> = {
            let Some(obj) = vm.heap.obj(h) else {
                return Ok(None);
            };
            if obj.has_host_data()
                || obj.proto() != self.obj_proto
                || obj.is_dict()
                || !obj.shape().is_plain_public()
            {
                None
            } else {
                Some(
                    vm.shapes
                        .keys(obj.shape())
                        .iter()
                        .enumerate()
                        .filter(|(_, k)| !k.is_symbol())
                        .map(|(i, &k)| (k, obj.slot(i as u32).unwrap_or_else(js_undef)))
                        .collect(),
                )
            }
        };
        let Some(props) = props else {
            return Ok(None);
        };
        let dst = vm.heap.alloc_object(self.obj_proto)?;
        write_obj_props(vm, dst, props, &mut |v, t| {
            self.work.push(CloneTask::Val(v, t))
        })?;
        Ok(Some(dst))
    }

    fn clone_object(&mut self, vm: &mut Vm, h: Handle, val: JsValue) -> EcmaResult<Handle> {
        if is_message_port(vm, h) {
            if !self.transfer_ports.contains(&h) {
                return Err(clone_err(vm, "MessagePort must be in transfer list."));
            }
            return alloc_message_port(vm);
        }
        if self.transfer_streams.contains(&h) {
            return Ok(h);
        }
        if is_non_cloneable_global(vm, h) {
            return Err(clone_err(vm, "Value could not be cloned."));
        }
        if let Some(dst) = self.clone_plain_fast(vm, h)? {
            return Ok(dst);
        }
        if let Some(blob) = vm.host_data::<BlobData>(h).cloned() {
            return self.clone_blob_or_file(vm, h, val, blob);
        }
        if let Some(ctor) = detect_error_kind(vm, h) {
            return self.clone_error(vm, h, val, ctor);
        }
        if let Some(brand) = inspect_brand(vm, self.helpers, val)? {
            return self.clone_brand(vm, brand);
        }
        let tag = call_h(vm, self.helpers, "getTag", &[val])?;
        if tag.is_string() && vm.format_value(tag) == "ImageData" {
            let wv = get_prop(vm, h, "width")?;
            let w = vm.to_number(wv);
            let hv = get_prop(vm, h, "height")?;
            let ht = vm.to_number(hv);
            let data_v = get_prop(vm, h, "data")?;
            let dst = alloc_object(vm)?;
            define_readonly_prop(vm, dst, "width", js_num(w))?;
            define_readonly_prop(vm, dst, "height", js_num(ht))?;
            let tag_s = js_str(vm, "ImageData")?;
            let _ = call_h(
                vm,
                self.helpers,
                "setTag",
                &[JsValue::from_handle(dst), tag_s],
            )?;
            self.work
                .push(CloneTask::Val(data_v, Target::ImageDataBuf(dst)));
            return Ok(dst);
        }
        let props = read_own_enumerable_props(vm, h)?;
        let dst = vm.heap.alloc_object(self.obj_proto)?;
        write_obj_props(vm, dst, props, &mut |v, t| {
            self.work.push(CloneTask::Val(v, t))
        })?;
        Ok(dst)
    }

    fn clone_brand(&mut self, vm: &mut Vm, brand: BrandKind) -> EcmaResult<Handle> {
        let out = match brand {
            BrandKind::Date(ms) => call_h(vm, self.helpers, "date", &[js_num(ms)])?,
            BrandKind::Bool(b) => call_h(vm, self.helpers, "bool", &[js_bool(b)])?,
            BrandKind::Num(n) => call_h(vm, self.helpers, "num", &[js_num(n)])?,
            BrandKind::Str(sh) => call_h(vm, self.helpers, "str", &[JsValue::from_handle(sh)])?,
            BrandKind::BigInt(bh) => {
                let sv = js_str(
                    vm,
                    &vm.heap
                        .js_bigint(bh)
                        .map_or_else(|| "0".to_owned(), |b| b.to_string()),
                )?;
                call_h(vm, self.helpers, "big", &[sv])?
            }
            BrandKind::Symbol => return Err(clone_err(vm, "Symbol wrapper could not be cloned.")),
        };
        out.as_handle()
            .ok_or_else(|| clone_err(vm, "Value could not be cloned."))
    }

    fn clone_blob_or_file(
        &mut self,
        vm: &mut Vm,
        h: Handle,
        val: JsValue,
        b: BlobData,
    ) -> EcmaResult<Handle> {
        let (nk, lk) = (js_str(vm, "name")?, js_str(vm, "lastModified")?);
        let has_n = call_h(vm, self.helpers, "hasOwn", &[val, nk])?
            .as_bool()
            .unwrap_or(false);
        let has_l = call_h(vm, self.helpers, "hasOwn", &[val, lk])?
            .as_bool()
            .unwrap_or(false);
        if has_n && has_l {
            let nv = get_prop(vm, h, "name")?;
            let name = vm.format_value(nv);
            let lmv = get_prop(vm, h, "lastModified")?;
            let lm = vm.to_number(lmv);
            make_cloned_file(
                vm,
                self.helpers,
                b.bytes.as_ref().clone(),
                b.mime_type,
                &name,
                lm,
            )
        } else {
            make_cloned_blob(vm, self.helpers, b.bytes.as_ref().clone(), b.mime_type)
        }
    }

    fn clone_error(
        &mut self,
        vm: &mut Vm,
        h: Handle,
        val: JsValue,
        ctor: &'static str,
    ) -> EcmaResult<Handle> {
        let nv = get_prop(vm, h, "name")?;
        let name = if nv.is_undefined() {
            ctor.to_owned()
        } else {
            vm.format_value(nv)
        };
        let mv = get_prop(vm, h, "message")?;
        let msg = if mv.is_undefined() {
            String::new()
        } else {
            vm.format_value(mv)
        };
        let sv = get_prop(vm, h, "stack")?;
        let stack = sv.is_string().then(|| vm.format_value(sv));
        let eh = build_error_obj(vm, self.helpers, ctor, &name, &msg, stack.as_deref())?
            .as_handle()
            .ok_or_else(|| clone_err(vm, "Value could not be cloned."))?;
        let ck = js_str(vm, "cause")?;
        if call_h(vm, self.helpers, "hasOwn", &[val, ck])?
            .as_bool()
            .unwrap_or(false)
        {
            self.work.push(CloneTask::Val(
                get_prop(vm, h, "cause")?,
                Target::ErrCause(eh),
            ));
        }
        Ok(eh)
    }
}

/// Perform fast direct same-realm HTML structured clone, returning transferred `MessagePort`s.
pub(crate) fn structured_clone_with_ports(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<(JsValue, Vec<Handle>)> {
    let helpers = ensure_helpers(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, val);
    push_gc_root(vm, JsValue::from_handle(helpers));
    let transfers = match parse_transfer_list(vm, helpers, transfer_val, true) {
        Ok(t) => t,
        Err(e) => {
            restore_gc_roots(vm, mark);
            return Err(e);
        }
    };
    for &bh in &transfers.buffers {
        push_gc_root(vm, JsValue::from_handle(bh));
    }
    for &ph in &transfers.ports {
        push_gc_root(vm, JsValue::from_handle(ph));
    }
    for &sh in &transfers.streams {
        push_gc_root(vm, JsValue::from_handle(sh));
    }
    let mut cloner = DirectCloner {
        helpers,
        obj_proto: vm.object_proto(),
        memo: HashMap::new(),
        transfer_ports: transfers.ports.iter().copied().collect(),
        transfer_streams: transfers.streams.iter().copied().collect(),
        root: js_undef(),
        work: Vec::new(),
        gc_pending: Vec::new(),
    };
    let cloned = cloner.run(vm, val);
    restore_gc_roots(vm, mark);
    let cloned = cloned?;
    for bh in transfers.buffers {
        vm.detach_array_buffer(JsValue::from_handle(bh))?;
    }
    let mut out_ports = Vec::with_capacity(transfers.ports.len());
    for src_p in transfers.ports {
        let dst_p = match cloner.memo.get(&src_p).copied() {
            Some(d) => d,
            None => alloc_message_port(vm)?,
        };
        complete_port_transfer(vm, src_p, dst_p);
        out_ports.push(dst_p);
    }
    Ok((cloned, out_ports))
}

/// Perform HTML structured clone of `val`, applying `transfer_val` (if provided).
pub(crate) fn structured_clone_with_transfer(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<JsValue> {
    structured_clone_with_ports(vm, val, transfer_val).map(|(v, _)| v)
}
