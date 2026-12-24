//! Iterative realm-independent serializer for HTML structured clone.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{arg, get_prop, js_str, js_undef};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

use super::channel::{BufferedPortMessage, is_message_port, prepare_port_for_cross_agent_transfer};
use super::structured_clone::{
    BrandKind, SNode, SStr, SVal, SerializedValue, call_h, clone_err, detect_error_kind,
    ensure_helpers, inspect_brand, is_non_cloneable_global, parse_transfer_list, read_array_extras,
    read_own_enumerable_props, sstr_from_handle, sstr_from_key,
};
use super::structured_clone_direct::structured_clone_with_transfer;

/// Serialized payload plus transferred `MessagePort` `(port_id, peer_id)` pairs
/// and any buffered messages drained from those ports in FIFO order.
pub(crate) struct CrossAgentSerialized {
    pub(crate) payload: SerializedValue,
    pub(crate) port_ids: Vec<u64>,
    pub(crate) port_peers: Vec<u64>,
    pub(crate) buffered_port_messages: Vec<BufferedPortMessage>,
}

enum SerTarget {
    Root,
    ObjProp(usize, SStr),
    ArrDense(usize, usize),
    ArrExtra(usize, SStr),
    MapKey(usize, usize),
    MapVal(usize, usize),
    SetItem(usize, usize),
    ErrorCause(usize),
    ImageDataBuf(usize),
}

struct Ser {
    helpers: Handle,
    root: SVal,
    nodes: Vec<SNode>,
    memo: HashMap<Handle, usize>,
    work: Vec<(JsValue, SerTarget)>,
}

impl Ser {
    fn assign(&mut self, target: SerTarget, val: SVal) {
        match target {
            SerTarget::Root => self.root = val,
            SerTarget::ObjProp(id, k) => {
                if let Some(SNode::Object(es)) = self.nodes.get_mut(id) {
                    es.push((k, val));
                }
            }
            SerTarget::ArrDense(id, idx) => {
                if let Some(SNode::Array { dense, .. }) = self.nodes.get_mut(id) {
                    dense.push((idx, val));
                }
            }
            SerTarget::ArrExtra(id, k) => {
                if let Some(SNode::Array { extra, .. }) = self.nodes.get_mut(id) {
                    extra.push((k, val));
                }
            }
            SerTarget::MapKey(id, idx) => {
                if let Some(SNode::Map(es)) = self.nodes.get_mut(id)
                    && let Some(s) = es.get_mut(idx)
                {
                    s.0 = val;
                }
            }
            SerTarget::MapVal(id, idx) => {
                if let Some(SNode::Map(es)) = self.nodes.get_mut(id)
                    && let Some(s) = es.get_mut(idx)
                {
                    s.1 = val;
                }
            }
            SerTarget::SetItem(id, idx) => {
                if let Some(SNode::Set(es)) = self.nodes.get_mut(id)
                    && let Some(s) = es.get_mut(idx)
                {
                    *s = val;
                }
            }
            SerTarget::ErrorCause(id) => {
                if let Some(SNode::Error(_, _, _, _, c)) = self.nodes.get_mut(id) {
                    *c = Some(val);
                }
            }
            SerTarget::ImageDataBuf(id) => {
                if let Some(SNode::ImageData(_, _, d)) = self.nodes.get_mut(id) {
                    *d = val;
                }
            }
        }
    }

    fn push_node(&mut self, handle: Handle, node: SNode) -> SVal {
        let id = self.nodes.len();
        self.nodes.push(node);
        self.memo.insert(handle, id);
        SVal::Node(id)
    }

    fn ser_ab(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<usize> {
        if let Some(&id) = self.memo.get(&h) {
            return Ok(id);
        }
        let Some(ab) = vm.heap.array_buffer(h) else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        if ab.detached {
            return Err(clone_err(vm, "Cannot clone a detached ArrayBuffer."));
        }
        let id = self.nodes.len();
        self.nodes.push(SNode::ArrayBuffer(ab.data.clone()));
        self.memo.insert(h, id);
        Ok(id)
    }

    fn run(&mut self, vm: &mut Vm, root_val: JsValue) -> EcmaResult<()> {
        self.work.push((root_val, SerTarget::Root));
        while let Some((val, target)) = self.work.pop() {
            if let Some(sv) = self.ser_step(vm, val)? {
                self.assign(target, sv);
            } else if let Some(h) = val.as_handle()
                && let Some(&id) = self.memo.get(&h)
            {
                self.assign(target, SVal::Node(id));
            }
        }
        Ok(())
    }

    fn ser_step(&mut self, vm: &mut Vm, val: JsValue) -> EcmaResult<Option<SVal>> {
        if val.is_undefined() {
            return Ok(Some(SVal::Undef));
        }
        if val.is_null() {
            return Ok(Some(SVal::Null));
        }
        if let Some(b) = val.as_bool() {
            return Ok(Some(SVal::Bool(b)));
        }
        if let Some(n) = val.as_number() {
            return Ok(Some(SVal::Num(n)));
        }
        let Some(h) = val.as_handle() else {
            return Ok(Some(SVal::Undef));
        };
        if let Some(&id) = self.memo.get(&h) {
            return Ok(Some(SVal::Node(id)));
        }
        match h.kind() {
            HeapKind::String => Ok(Some(SVal::Str(sstr_from_handle(vm, h)))),
            HeapKind::BigInt => Ok(Some(SVal::BigInt(
                vm.heap
                    .js_bigint(h)
                    .map_or_else(|| "0".to_owned(), |b| b.to_string()),
            ))),
            HeapKind::ArrayBuffer => self.ser_ab(vm, h).map(|id| Some(SVal::Node(id))),
            HeapKind::TypedArray => self.ser_ta(vm, h).map(Some),
            HeapKind::DataView => self.ser_dv(vm, h).map(Some),
            HeapKind::RegExp => vm
                .heap
                .regexp(h)
                .map(|r| (r.source.clone(), r.flags.clone()))
                .map(|(s, f)| Some(self.push_node(h, SNode::RegExp(s, f))))
                .ok_or_else(|| clone_err(vm, "Value could not be cloned.")),
            HeapKind::Map | HeapKind::Set | HeapKind::Array => self.ser_collection(vm, h),
            HeapKind::Object => self.ser_obj(vm, h, val),
            HeapKind::Symbol => Err(clone_err(vm, "Symbol could not be cloned.")),
            _ => Err(clone_err(vm, "Value could not be cloned.")),
        }
    }

    fn ser_collection(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<Option<SVal>> {
        match h.kind() {
            HeapKind::Map => {
                let raw: Vec<(JsValue, JsValue)> = vm
                    .heap
                    .map(h)
                    .map(|m| m.entries.iter().copied().collect())
                    .unwrap_or_default();
                let id = self.nodes.len();
                self.nodes
                    .push(SNode::Map(vec![(SVal::Undef, SVal::Undef); raw.len()]));
                self.memo.insert(h, id);
                for (i, (k, v)) in raw.into_iter().enumerate().rev() {
                    self.work.push((v, SerTarget::MapVal(id, i)));
                    self.work.push((k, SerTarget::MapKey(id, i)));
                }
            }
            HeapKind::Set => {
                let raw: Vec<JsValue> = match vm.heap.cell(h) {
                    Some(ecmar::heap::CellRef::Set(s)) => s.entries.iter().copied().collect(),
                    _ => Vec::new(),
                };
                let id = self.nodes.len();
                self.nodes.push(SNode::Set(vec![SVal::Undef; raw.len()]));
                self.memo.insert(h, id);
                for (i, v) in raw.into_iter().enumerate().rev() {
                    self.work.push((v, SerTarget::SetItem(id, i)));
                }
            }
            _ => {
                let items: Vec<JsValue> = vm.heap.array(h).map(|a| a.to_vec()).unwrap_or_default();
                let (len, extras) = read_array_extras(vm, h, items.len())?;
                let id = self.nodes.len();
                self.nodes.push(SNode::Array {
                    len,
                    dense: Vec::new(),
                    extra: Vec::with_capacity(extras.len()),
                });
                self.memo.insert(h, id);
                for (k, v) in extras.into_iter().rev() {
                    self.work
                        .push((v, SerTarget::ArrExtra(id, sstr_from_key(vm, k))));
                }
                for (i, it) in items.into_iter().enumerate().rev() {
                    if !it.is_empty() {
                        self.work.push((it, SerTarget::ArrDense(id, i)));
                    }
                }
            }
        }
        Ok(None)
    }

    fn ser_ta(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<SVal> {
        let Some((k, buf, off, len, auto)) = vm
            .heap
            .typed_array(h)
            .map(|t| (t.kind, t.buffer, t.byte_offset, t.length, t.auto_length))
        else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        let bnode = self.ser_ab(vm, buf)?;
        let rlen = if auto {
            vm.heap
                .buffer_bytes(buf)
                .map_or(0, <[u8]>::len)
                .saturating_sub(off)
                / k.byte_width()
        } else {
            len
        };
        Ok(self.push_node(h, SNode::TypedArray(k, bnode, off, rlen)))
    }

    fn ser_dv(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<SVal> {
        let Some((buf, off, blen, auto)) = vm
            .heap
            .data_view(h)
            .map(|d| (d.buffer, d.byte_offset, d.byte_length, d.auto_length))
        else {
            return Err(clone_err(vm, "Value could not be cloned."));
        };
        let bnode = self.ser_ab(vm, buf)?;
        let rlen = if auto {
            vm.heap
                .buffer_bytes(buf)
                .map_or(0, <[u8]>::len)
                .saturating_sub(off)
        } else {
            blen
        };
        Ok(self.push_node(h, SNode::DataView(bnode, off, rlen)))
    }

    fn ser_obj(&mut self, vm: &mut Vm, h: Handle, val: JsValue) -> EcmaResult<Option<SVal>> {
        if is_non_cloneable_global(vm, h) || is_message_port(vm, h) {
            return Err(clone_err(vm, "Value could not be cloned."));
        }
        if let Some(blob) = vm.host_data::<BlobData>(h).cloned() {
            return self.ser_blob_or_file(vm, h, val, blob).map(Some);
        }
        if let Some(kind) = detect_error_kind(vm, h) {
            self.ser_error(vm, h, val, kind)?;
            return Ok(None);
        }
        if let Some(brand) = inspect_brand(vm, self.helpers, val)? {
            let node = match brand {
                BrandKind::Date(ms) => SNode::Date(ms),
                BrandKind::Bool(b) => SNode::BoxBool(b),
                BrandKind::Num(n) => SNode::BoxNum(n),
                BrandKind::Str(sh) => SNode::BoxStr(sstr_from_handle(vm, sh)),
                BrandKind::BigInt(bh) => SNode::BoxBigInt(
                    vm.heap
                        .js_bigint(bh)
                        .map_or_else(|| "0".to_owned(), |b| b.to_string()),
                ),
                BrandKind::Symbol => {
                    return Err(clone_err(vm, "Symbol wrapper could not be cloned."));
                }
            };
            return Ok(Some(self.push_node(h, node)));
        }
        let tag = call_h(vm, self.helpers, "getTag", &[val])?;
        if tag.is_string() && vm.format_value(tag) == "ImageData" {
            let wv = get_prop(vm, h, "width")?;
            let w = vm.to_number(wv);
            let hv = get_prop(vm, h, "height")?;
            let ht = vm.to_number(hv);
            let data_v = get_prop(vm, h, "data")?;
            let id = self.nodes.len();
            self.nodes.push(SNode::ImageData(w, ht, SVal::Undef));
            self.memo.insert(h, id);
            self.work.push((data_v, SerTarget::ImageDataBuf(id)));
            return Ok(None);
        }
        let props = read_own_enumerable_props(vm, h)?;
        let id = self.nodes.len();
        self.nodes
            .push(SNode::Object(Vec::with_capacity(props.len())));
        self.memo.insert(h, id);
        for (k, v) in props.into_iter().rev() {
            self.work
                .push((v, SerTarget::ObjProp(id, sstr_from_key(vm, k))));
        }
        Ok(None)
    }

    fn ser_blob_or_file(
        &mut self,
        vm: &mut Vm,
        h: Handle,
        val: JsValue,
        b: BlobData,
    ) -> EcmaResult<SVal> {
        let (nk, lk) = (js_str(vm, "name")?, js_str(vm, "lastModified")?);
        let has_n = call_h(vm, self.helpers, "hasOwn", &[val, nk])?
            .as_bool()
            .unwrap_or(false);
        let has_l = call_h(vm, self.helpers, "hasOwn", &[val, lk])?
            .as_bool()
            .unwrap_or(false);
        let node = if has_n && has_l {
            let nv = get_prop(vm, h, "name")?;
            let name = vm.format_value(nv);
            let lmv = get_prop(vm, h, "lastModified")?;
            let lm = vm.to_number(lmv);
            SNode::File(b.bytes.as_ref().clone(), b.mime_type, name, lm)
        } else {
            SNode::Blob(b.bytes.as_ref().clone(), b.mime_type)
        };
        Ok(self.push_node(h, node))
    }

    fn ser_error(
        &mut self,
        vm: &mut Vm,
        h: Handle,
        val: JsValue,
        ctor: &'static str,
    ) -> EcmaResult<()> {
        let id = self.nodes.len();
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
        self.nodes.push(SNode::Error(ctor, name, msg, stack, None));
        self.memo.insert(h, id);
        let ck = js_str(vm, "cause")?;
        if call_h(vm, self.helpers, "hasOwn", &[val, ck])?
            .as_bool()
            .unwrap_or(false)
        {
            self.work
                .push((get_prop(vm, h, "cause")?, SerTarget::ErrorCause(id)));
        }
        Ok(())
    }
}

/// Serialize `val` into a realm-independent graph, validating and detaching `transfer_val`.
pub(crate) fn serialize_for_transfer(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<SerializedValue> {
    serialize_for_transfer_inner(vm, val, transfer_val, false).map(|s| s.payload)
}

/// Serialize `val` for cross-agent delivery, allowing and extracting transferred `MessagePort`s.
pub(crate) fn serialize_for_transfer_with_ports(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<CrossAgentSerialized> {
    serialize_for_transfer_inner(vm, val, transfer_val, true)
}

fn serialize_for_transfer_inner(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
    allow_ports: bool,
) -> EcmaResult<CrossAgentSerialized> {
    let helpers = ensure_helpers(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, val);
    push_gc_root(vm, JsValue::from_handle(helpers));
    let transfers = match parse_transfer_list(vm, helpers, transfer_val, allow_ports) {
        Ok(t) => t,
        Err(e) => {
            restore_gc_roots(vm, mark);
            return Err(e);
        }
    };
    for &th in &transfers.buffers {
        push_gc_root(vm, JsValue::from_handle(th));
    }
    for &ph in &transfers.ports {
        push_gc_root(vm, JsValue::from_handle(ph));
    }
    let mut ser = Ser {
        helpers,
        root: SVal::Undef,
        nodes: Vec::new(),
        memo: HashMap::new(),
        work: Vec::new(),
    };
    let res = ser.run(vm, val);
    restore_gc_roots(vm, mark);
    res?;
    for th in transfers.buffers {
        vm.detach_array_buffer(JsValue::from_handle(th))?;
    }
    let mut port_ids = Vec::with_capacity(transfers.ports.len());
    let mut port_peers = Vec::with_capacity(transfers.ports.len());
    let mut buffered_port_messages = Vec::new();
    for ph in transfers.ports {
        let (pid, peer_id, mut buffered) = prepare_port_for_cross_agent_transfer(vm, ph)?;
        if pid != 0 {
            port_ids.push(pid);
            port_peers.push(peer_id);
        }
        buffered_port_messages.append(&mut buffered);
    }
    Ok(CrossAgentSerialized {
        payload: SerializedValue {
            root: ser.root,
            nodes: ser.nodes,
        },
        port_ids,
        port_peers,
        buffered_port_messages,
    })
}

pub(super) fn global_structured_clone(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let transfer = if let Some(opt_h) = arg(args, 1).as_handle()
        && matches!(opt_h.kind(), HeapKind::Object | HeapKind::Proxy)
    {
        get_prop(vm, opt_h, "transfer")?
    } else {
        js_undef()
    };
    structured_clone_with_transfer(vm, arg(args, 0), transfer)
}
