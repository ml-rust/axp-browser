//! Spec-compliant HTML structured clone (`StructuredSerializeWithTransfer` /
//! `StructuredDeserialize`) with a realm-independent graph IR for `Worker`,
//! `history.state`, `structuredClone`, `window.postMessage`, and `MessagePort`.

use std::collections::{HashMap, HashSet};

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaError, EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    arg, get_prop, get_vm_data, js_str, js_undef, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

use super::structured_clone_de::structured_clone_with_transfer;

const MAX_CLONE_DEPTH: usize = 64;
const CLONE_HELPERS_GLOBAL: &str = "__axp_clone_helpers";

const CLONE_HELPERS_SRC: &str = "(function(){var dt=Date.prototype.getTime,bv=Boolean.prototype.valueOf,nv=Number.prototype.valueOf,sv=String.prototype.valueOf,iv=BigInt.prototype.valueOf,keys=Object.keys,hasOwn=Object.prototype.hasOwnProperty,def=Object.defineProperty,desc=Object.getOwnPropertyDescriptor,tag=Symbol.toStringTag,Big=BigInt;return{date:function(m){return new Date(m);},map:function(){return new Map();},set:function(){return new Set();},re:function(s,f){return new RegExp(s,f);},bool:function(b){return new Boolean(b);},num:function(n){return new Number(n);},str:function(s){return new String(s);},big:function(s){return Object(Big(s));},bigPrim:function(s){return Big(s);},dv:function(b,o,l){return new DataView(b,o,l);},ta:function(n,b,o,l){return new globalThis[n](b,o,l);},err:function(n,m){var C=globalThis[n]||Error;return new C(m);},brand:function(v){try{return[1,dt.call(v)];}catch(_){}try{return[2,bv.call(v)];}catch(_){}try{return[3,nv.call(v)];}catch(_){}try{return[4,sv.call(v)];}catch(_){}try{return[5,iv.call(v)];}catch(_){}return null;},keys:function(v){return keys(v);},hasOwn:function(v,k){return hasOwn.call(v,k);},getTag:function(v){try{var d=desc(v,tag);return d?d.value:undefined;}catch(_){return undefined;}},setTag:function(o,t){def(o,tag,{value:t,writable:false,enumerable:false,configurable:true});}};})()";

#[derive(Clone, Copy)]
struct CloneHelpersRoot(Handle);

#[derive(Clone, Debug)]
pub(super) enum SVal {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    BigInt(String),
    Node(usize),
}

impl SVal {
    fn byte_len(&self) -> usize {
        match self {
            Self::Str(s) | Self::BigInt(s) => s.len(),
            _ => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum SNode {
    Date(f64),
    RegExp(String, String),
    BoxBool(bool),
    BoxNum(f64),
    BoxStr(String),
    BoxBigInt(String),
    ArrayBuffer(Vec<u8>),
    TypedArray(TypedArrayKind, usize, usize, usize),
    DataView(usize, usize, usize),
    Blob(Vec<u8>, String),
    File(Vec<u8>, String, String, f64),
    ImageData(f64, f64, SVal),
    Error(&'static str, String, String, Option<String>, Option<SVal>),
    Array(usize, Vec<(usize, SVal)>),
    Map(Vec<(SVal, SVal)>),
    Set(Vec<SVal>),
    Object(Vec<(String, SVal)>),
}

impl SNode {
    fn byte_len(&self) -> usize {
        match self {
            Self::Date(_)
            | Self::BoxBool(_)
            | Self::BoxNum(_)
            | Self::TypedArray(..)
            | Self::DataView(..) => 0,
            Self::RegExp(s, f) => s.len().saturating_add(f.len()),
            Self::BoxStr(s) | Self::BoxBigInt(s) => s.len(),
            Self::ArrayBuffer(b) => b.len(),
            Self::Blob(b, m) => b.len().saturating_add(m.len()),
            Self::File(b, m, n, _) => b.len().saturating_add(m.len()).saturating_add(n.len()),
            Self::ImageData(_, _, d) => d.byte_len(),
            Self::Error(_, n, m, st, c) => n
                .len()
                .saturating_add(m.len())
                .saturating_add(st.as_ref().map_or(0, String::len))
                .saturating_add(c.as_ref().map_or(0, SVal::byte_len)),
            Self::Array(_, es) => es
                .iter()
                .fold(0, |a, (_, v)| a.saturating_add(v.byte_len())),
            Self::Map(es) => es.iter().fold(0, |a, (k, v)| {
                a.saturating_add(k.byte_len()).saturating_add(v.byte_len())
            }),
            Self::Set(es) => es.iter().fold(0, |a, v| a.saturating_add(v.byte_len())),
            Self::Object(es) => es.iter().fold(0, |a, (k, v)| {
                a.saturating_add(k.len()).saturating_add(v.byte_len())
            }),
        }
    }
}

/// Realm-independent structured-clone value graph preserving cycles and shared buffers.
#[derive(Clone, Debug)]
pub(crate) struct SerializedValue {
    pub(super) root: SVal,
    pub(super) nodes: Vec<SNode>,
}

impl SerializedValue {
    /// Construct a serialized `null` value.
    pub(crate) fn null() -> Self {
        Self {
            root: SVal::Null,
            nodes: Vec::new(),
        }
    }

    /// Approximate payload byte length for quota enforcement.
    pub(crate) fn byte_len(&self) -> usize {
        self.nodes.iter().fold(self.root.byte_len(), |acc, n| {
            acc.saturating_add(n.byte_len())
        })
    }
}

fn clone_err(vm: &mut Vm, msg: &str) -> EcmaError {
    throw_dom_exception(vm, "DataCloneError", msg)
}

pub(super) fn ensure_helpers(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CloneHelpersRoot>(vm).copied() {
        return Ok(root.0);
    }
    if let Some(h) = vm
        .get_global(CLONE_HELPERS_GLOBAL)
        .and_then(|v| v.as_handle())
    {
        set_vm_data(vm, CloneHelpersRoot(h));
        return Ok(h);
    }
    let val = vm.eval_source(CLONE_HELPERS_SRC)?;
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("failed to initialize structured clone helpers"))?;
    vm.set_global(CLONE_HELPERS_GLOBAL, val);
    set_vm_data(vm, CloneHelpersRoot(handle));
    Ok(handle)
}

pub(super) fn call_h(
    vm: &mut Vm,
    helpers: Handle,
    name: &str,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let f = get_prop(vm, helpers, name)?;
    vm.call_value(f, JsValue::from_handle(helpers), args)
}

fn parse_transfer_list(vm: &mut Vm, transfer_val: JsValue) -> EcmaResult<Vec<Handle>> {
    if transfer_val.is_nullish() {
        return Ok(Vec::new());
    }
    let Some(items) = transfer_val
        .as_handle()
        .and_then(|h| vm.heap.array(h))
        .map(|a| a.to_vec())
    else {
        return Err(type_error(
            "Transfer list must be an array of transferables.",
        ));
    };
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(th) = item.as_handle() else {
            return Err(clone_err(vm, "Value could not be transferred."));
        };
        let Some(ab) = vm.heap.array_buffer(th) else {
            return Err(clone_err(
                vm,
                "Object in transfer list is not transferable.",
            ));
        };
        if ab.detached {
            return Err(clone_err(
                vm,
                "ArrayBuffer in transfer list is already detached.",
            ));
        }
        if !seen.insert(th) {
            return Err(clone_err(vm, "Duplicate transferable in transfer list."));
        }
        out.push(th);
    }
    Ok(out)
}

fn is_non_cloneable_global(vm: &Vm, h: Handle) -> bool {
    vm.host_data::<crate::js::element::ElementHandle>(h)
        .is_some()
        || vm
            .host_data::<crate::js::iframe::ChildWindowHandle>(h)
            .is_some()
        || vm.get_global("window").and_then(|v| v.as_handle()) == Some(h)
        || vm.get_global("document").and_then(|v| v.as_handle()) == Some(h)
}

fn detect_error_kind(vm: &mut Vm, handle: Handle) -> Option<&'static str> {
    let mut chain = Vec::new();
    let mut cur = vm.heap.proto_of(handle);
    for _ in 0..32 {
        let Some(p) = cur else { break };
        chain.push(p);
        cur = vm.heap.proto_of(p);
    }
    if chain.is_empty() {
        return None;
    }
    const CTORS: [&str; 8] = [
        "DOMException",
        "TypeError",
        "RangeError",
        "SyntaxError",
        "ReferenceError",
        "URIError",
        "EvalError",
        "Error",
    ];
    for name in CTORS {
        let Some(ctor) = vm.get_global(name) else {
            continue;
        };
        let Ok(proto) = vm.get_property(ctor, "prototype") else {
            continue;
        };
        if let Some(ph) = proto.as_handle()
            && chain.contains(&ph)
        {
            return Some(name);
        }
    }
    None
}

pub(super) fn ta_ctor_name(kind: TypedArrayKind) -> &'static str {
    match kind {
        TypedArrayKind::Int8 => "Int8Array",
        TypedArrayKind::Uint8 => "Uint8Array",
        TypedArrayKind::Uint8Clamped => "Uint8ClampedArray",
        TypedArrayKind::Int16 => "Int16Array",
        TypedArrayKind::Uint16 => "Uint16Array",
        TypedArrayKind::Int32 => "Int32Array",
        TypedArrayKind::Uint32 => "Uint32Array",
        TypedArrayKind::Float16 => "Float16Array",
        TypedArrayKind::Float32 => "Float32Array",
        TypedArrayKind::Float64 => "Float64Array",
        TypedArrayKind::BigInt64 => "BigInt64Array",
        TypedArrayKind::BigUint64 => "BigUint64Array",
    }
}

struct Ser {
    helpers: Handle,
    nodes: Vec<SNode>,
    memo: HashMap<Handle, usize>,
}

impl Ser {
    fn push(&mut self, handle: Handle, node: SNode) -> SVal {
        let id = self.nodes.len();
        self.nodes.push(node);
        self.memo.insert(handle, id);
        SVal::Node(id)
    }

    fn reserve(&mut self, handle: Handle) -> usize {
        let id = self.nodes.len();
        self.nodes.push(SNode::Object(Vec::new()));
        self.memo.insert(handle, id);
        id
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

    fn ser_val(&mut self, vm: &mut Vm, val: JsValue, depth: usize) -> EcmaResult<SVal> {
        if depth > MAX_CLONE_DEPTH {
            return Err(clone_err(vm, "Maximum structured clone depth exceeded."));
        }
        if val.is_undefined() {
            return Ok(SVal::Undef);
        }
        if val.is_null() {
            return Ok(SVal::Null);
        }
        if let Some(b) = val.as_bool() {
            return Ok(SVal::Bool(b));
        }
        if let Some(n) = val.as_number() {
            return Ok(SVal::Num(n));
        }
        let Some(h) = val.as_handle() else {
            return Ok(SVal::Undef);
        };
        if let Some(&id) = self.memo.get(&h) {
            return Ok(SVal::Node(id));
        }
        match h.kind() {
            HeapKind::String => Ok(SVal::Str(vm.format_value(val))),
            HeapKind::BigInt => {
                let s = vm
                    .heap
                    .js_bigint(h)
                    .map_or_else(|| "0".to_owned(), |b| b.to_string());
                Ok(SVal::BigInt(s))
            }
            HeapKind::ArrayBuffer => self.ser_ab(vm, h).map(SVal::Node),
            HeapKind::TypedArray => self.ser_ta(vm, h),
            HeapKind::DataView => self.ser_dv(vm, h),
            HeapKind::RegExp => match vm
                .heap
                .regexp(h)
                .map(|r| (r.source.clone(), r.flags.clone()))
            {
                Some((s, f)) => Ok(self.push(h, SNode::RegExp(s, f))),
                None => Err(clone_err(vm, "Value could not be cloned.")),
            },
            HeapKind::Map => self.ser_map(vm, h, depth),
            HeapKind::Set => self.ser_set(vm, h, depth),
            HeapKind::Array => self.ser_array(vm, h, depth),
            HeapKind::Object => self.ser_obj(vm, h, val, depth),
            HeapKind::Symbol => Err(clone_err(vm, "Symbol could not be cloned.")),
            _ => Err(clone_err(vm, "Value could not be cloned.")),
        }
    }

    fn ser_ta(&mut self, vm: &mut Vm, h: Handle) -> EcmaResult<SVal> {
        let Some((kind, buf, off, len, auto)) = vm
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
                / kind.byte_width()
        } else {
            len
        };
        Ok(self.push(h, SNode::TypedArray(kind, bnode, off, rlen)))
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
        Ok(self.push(h, SNode::DataView(bnode, off, rlen)))
    }

    fn ser_map(&mut self, vm: &mut Vm, h: Handle, depth: usize) -> EcmaResult<SVal> {
        let raw: Vec<(JsValue, JsValue)> = vm
            .heap
            .map(h)
            .map(|m| m.entries.iter().copied().collect())
            .unwrap_or_default();
        let id = self.reserve(h);
        let mark = save_gc_roots(vm);
        for &(k, v) in &raw {
            push_gc_root(vm, k);
            push_gc_root(vm, v);
        }
        let mut out = Vec::with_capacity(raw.len());
        let res: EcmaResult<()> = raw.into_iter().try_for_each(|(k, v)| {
            let sk = self.ser_val(vm, k, depth + 1)?;
            let sv = self.ser_val(vm, v, depth + 1)?;
            out.push((sk, sv));
            Ok(())
        });
        restore_gc_roots(vm, mark);
        res?;
        self.nodes[id] = SNode::Map(out);
        Ok(SVal::Node(id))
    }

    fn ser_set(&mut self, vm: &mut Vm, h: Handle, depth: usize) -> EcmaResult<SVal> {
        let raw: Vec<JsValue> = match vm.heap.cell(h) {
            Some(ecmar::heap::CellRef::Set(s)) => s.entries.iter().copied().collect(),
            _ => Vec::new(),
        };
        let id = self.reserve(h);
        let mark = save_gc_roots(vm);
        for &v in &raw {
            push_gc_root(vm, v);
        }
        let mut out = Vec::with_capacity(raw.len());
        let res: EcmaResult<()> = raw.into_iter().try_for_each(|v| {
            out.push(self.ser_val(vm, v, depth + 1)?);
            Ok(())
        });
        restore_gc_roots(vm, mark);
        res?;
        self.nodes[id] = SNode::Set(out);
        Ok(SVal::Node(id))
    }

    fn ser_array(&mut self, vm: &mut Vm, h: Handle, depth: usize) -> EcmaResult<SVal> {
        let items: Vec<JsValue> = vm.heap.array(h).map(|a| a.to_vec()).unwrap_or_default();
        let len = items.len();
        let id = self.reserve(h);
        let mark = save_gc_roots(vm);
        for &it in &items {
            if !it.is_empty() {
                push_gc_root(vm, it);
            }
        }
        let mut entries = Vec::new();
        let res: EcmaResult<()> = items.into_iter().enumerate().try_for_each(|(i, it)| {
            if !it.is_empty() {
                entries.push((i, self.ser_val(vm, it, depth + 1)?));
            }
            Ok(())
        });
        restore_gc_roots(vm, mark);
        res?;
        self.nodes[id] = SNode::Array(len, entries);
        Ok(SVal::Node(id))
    }

    fn ser_obj(&mut self, vm: &mut Vm, h: Handle, val: JsValue, depth: usize) -> EcmaResult<SVal> {
        if is_non_cloneable_global(vm, h) {
            return Err(clone_err(vm, "Value could not be cloned."));
        }
        if let Some(blob) = vm.host_data::<BlobData>(h).cloned() {
            return self.ser_blob_or_file(vm, h, val, blob);
        }
        if let Some(kind) = detect_error_kind(vm, h) {
            return self.ser_error(vm, h, val, kind, depth);
        }
        if let Some(node) = self.ser_brand(vm, val)? {
            return Ok(self.push(h, node));
        }
        let tag = call_h(vm, self.helpers, "getTag", &[val])?;
        if tag.is_string() && vm.format_value(tag) == "ImageData" {
            let wv = get_prop(vm, h, "width")?;
            let w = vm.to_number(wv);
            let hv = get_prop(vm, h, "height")?;
            let ht = vm.to_number(hv);
            let data_v = get_prop(vm, h, "data")?;
            let id = self.reserve(h);
            let data = self.ser_val(vm, data_v, depth + 1)?;
            self.nodes[id] = SNode::ImageData(w, ht, data);
            return Ok(SVal::Node(id));
        }
        let keys_v = call_h(vm, self.helpers, "keys", &[val])?;
        let keys: Vec<String> = keys_v
            .as_handle()
            .and_then(|kh| vm.heap.array(kh))
            .map(|a| a.iter().copied().map(|v| vm.format_value(v)).collect())
            .unwrap_or_default();
        let id = self.reserve(h);
        let mark = save_gc_roots(vm);
        push_gc_root(vm, val);
        let mut entries = Vec::with_capacity(keys.len());
        let res: EcmaResult<()> = keys.into_iter().try_for_each(|k| {
            let v = get_prop(vm, h, &k)?;
            entries.push((k, self.ser_val(vm, v, depth + 1)?));
            Ok(())
        });
        restore_gc_roots(vm, mark);
        res?;
        self.nodes[id] = SNode::Object(entries);
        Ok(SVal::Node(id))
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
        Ok(self.push(h, node))
    }

    fn ser_error(
        &mut self,
        vm: &mut Vm,
        h: Handle,
        val: JsValue,
        ctor: &'static str,
        depth: usize,
    ) -> EcmaResult<SVal> {
        let id = self.reserve(h);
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
        let ck = js_str(vm, "cause")?;
        let cause = if call_h(vm, self.helpers, "hasOwn", &[val, ck])?
            .as_bool()
            .unwrap_or(false)
        {
            let cv = get_prop(vm, h, "cause")?;
            Some(self.ser_val(vm, cv, depth + 1)?)
        } else {
            None
        };
        self.nodes[id] = SNode::Error(ctor, name, msg, stack, cause);
        Ok(SVal::Node(id))
    }

    fn ser_brand(&mut self, vm: &mut Vm, val: JsValue) -> EcmaResult<Option<SNode>> {
        let res = call_h(vm, self.helpers, "brand", &[val])?;
        let Some(items) = res
            .as_handle()
            .and_then(|h| vm.heap.array(h))
            .map(|a| a.to_vec())
        else {
            return Ok(None);
        };
        if items.len() < 2 {
            return Ok(None);
        }
        let inner = items[1];
        Ok(match items[0].as_number().unwrap_or(0.0) as i32 {
            1 => Some(SNode::Date(vm.to_number(inner))),
            2 => Some(SNode::BoxBool(inner.as_bool().unwrap_or(false))),
            3 => Some(SNode::BoxNum(vm.to_number(inner))),
            4 => Some(SNode::BoxStr(vm.format_value(inner))),
            5 => Some(SNode::BoxBigInt(
                inner
                    .as_handle()
                    .and_then(|h| vm.heap.js_bigint(h))
                    .map_or_else(|| "0".to_owned(), |b| b.to_string()),
            )),
            _ => None,
        })
    }
}

/// Serialize `val` into a realm-independent graph, validating and detaching `transfer_val`.
pub(crate) fn serialize_for_transfer(
    vm: &mut Vm,
    val: JsValue,
    transfer_val: JsValue,
) -> EcmaResult<SerializedValue> {
    let transfers = parse_transfer_list(vm, transfer_val)?;
    let helpers = ensure_helpers(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, val);
    push_gc_root(vm, JsValue::from_handle(helpers));
    for &th in &transfers {
        push_gc_root(vm, JsValue::from_handle(th));
    }
    let mut ser = Ser {
        helpers,
        nodes: Vec::new(),
        memo: HashMap::new(),
    };
    let root = ser.ser_val(vm, val, 0);
    restore_gc_roots(vm, mark);
    let root = root?;
    for th in transfers {
        vm.detach_array_buffer(JsValue::from_handle(th))?;
    }
    Ok(SerializedValue {
        root,
        nodes: ser.nodes,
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
