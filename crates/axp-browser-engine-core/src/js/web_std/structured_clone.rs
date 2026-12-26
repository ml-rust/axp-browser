//! Spec-compliant HTML structured clone (`StructuredSerializeWithTransfer` /
//! `StructuredDeserialize`) with a realm-independent iterative graph IR for `Worker`,
//! `history.state`, `structuredClone`, `window.postMessage`, and `MessagePort`.

use std::collections::HashSet;

use ecmar::heap::{TypedArrayKind, decode_utf16_key, encode_utf16_key};
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, PropertyDescriptor, PropertyKey, Vm};

use crate::js::ecmar_rt::{
    get_prop, get_vm_data, js_str, js_undef, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

use super::channel::{is_message_port, is_port_detached, root_clone_helpers};

const SPARSE_LEN_KEY: &str = "\u{0001}__sym_sparse_len";
pub(super) const MAX_DENSE_SPARSE_ALLOC: usize = 1_000_000;

const CLONE_HELPERS_SRC: &str = "(function(){\
var dt=Date.prototype.getTime,bv=Boolean.prototype.valueOf,nv=Number.prototype.valueOf,\
sv=String.prototype.valueOf,iv=BigInt.prototype.valueOf,yv=Symbol.prototype.valueOf,\
hasOwn=Object.prototype.hasOwnProperty,def=Object.defineProperty,\
desc=Object.getOwnPropertyDescriptor,tag=Symbol.toStringTag,iter=Symbol.iterator,\
Big=BigInt,M=Map,mSet=Map.prototype.set,S=Set,sAdd=Set.prototype.add,\
D=Date,R=RegExp,Bo=Boolean,Nu=Number,St=String,DV=DataView,Obj=Object,\
tas={Int8Array:Int8Array,Uint8Array:Uint8Array,Uint8ClampedArray:Uint8ClampedArray,\
Int16Array:Int16Array,Uint16Array:Uint16Array,Int32Array:Int32Array,Uint32Array:Uint32Array,\
Float16Array:typeof Float16Array==='function'?Float16Array:Uint16Array,\
Float32Array:Float32Array,Float64Array:Float64Array,\
BigInt64Array:BigInt64Array,BigUint64Array:BigUint64Array},\
errs={Error:Error,TypeError:TypeError,RangeError:RangeError,SyntaxError:SyntaxError,\
ReferenceError:ReferenceError,URIError:URIError,EvalError:EvalError};\
return{date:function(m){return new D(m);},map:function(){return new M();},\
mapSet:function(m,k,v){return mSet.call(m,k,v);},set:function(){return new S();},\
setAdd:function(s,v){return sAdd.call(s,v);},re:function(s,f){return new R(s,f);},\
bool:function(b){return new Bo(b);},num:function(n){return new Nu(n);},\
str:function(s){return new St(s);},big:function(s){return Obj(Big(s));},\
bigPrim:function(s){return Big(s);},dv:function(b,o,l){return new DV(b,o,l);},\
ta:function(n,b,o,l){var C=tas[n];return new C(b,o,l);},\
err:function(n,m){var C=errs[n]||errs.Error;return new C(m);},\
brand:function(v){try{return[1,dt.call(v)];}catch(_){}\
try{return[2,bv.call(v)];}catch(_){}try{return[3,nv.call(v)];}catch(_){}\
try{return[4,sv.call(v)];}catch(_){}try{return[5,iv.call(v)];}catch(_){}\
try{yv.call(v);return[6];}catch(_){}return null;},\
hasOwn:function(v,k){return hasOwn.call(v,k);},\
getTag:function(v){try{var d=desc(v,tag);return d?d.value:undefined;}catch(_){return undefined;}},\
setTag:function(o,t){def(o,tag,{value:t,writable:false,enumerable:false,configurable:true});},\
getIter:function(v){var fn=v[iter];return typeof fn==='function'?fn.call(v):null;}};})()";

#[derive(Clone, Copy)]
struct CloneHelpersRoot(Handle);

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SStr {
    Utf8(String),
    Utf16(Vec<u16>),
}

impl SStr {
    fn byte_len(&self) -> usize {
        match self {
            Self::Utf8(s) => s.len(),
            Self::Utf16(u) => u.len().saturating_mul(2),
        }
    }

    pub(super) fn to_js(&self, vm: &mut Vm) -> EcmaResult<JsValue> {
        match self {
            Self::Utf8(s) => js_str(vm, s),
            Self::Utf16(u) => vm.heap.alloc_utf16_string(u).map(JsValue::from_handle),
        }
    }

    pub(super) fn to_property_key(&self, vm: &mut Vm) -> PropertyKey {
        match self {
            Self::Utf8(s) => vm.shapes.atoms.key(s),
            Self::Utf16(u) => {
                let enc = encode_utf16_key(u);
                vm.shapes.atoms.key(&enc)
            }
        }
    }
}

pub(super) fn sstr_from_handle(vm: &Vm, h: Handle) -> SStr {
    if vm.heap.string_has_lone_surrogate(h) {
        SStr::Utf16(vm.heap.collect_utf16_units(h))
    } else {
        SStr::Utf8(vm.heap.get_string_lossy(h).unwrap_or_default().into_owned())
    }
}

pub(super) fn sstr_from_key(vm: &Vm, key: PropertyKey) -> SStr {
    let raw = vm.shapes.key_name(key);
    match decode_utf16_key(&raw) {
        Some(units) => SStr::Utf16(units),
        None => SStr::Utf8(raw.into_owned()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SVal {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(SStr),
    BigInt(String),
    Node(usize),
}

impl SVal {
    fn byte_len(&self) -> usize {
        match self {
            Self::Str(s) => s.byte_len(),
            Self::BigInt(s) => s.len(),
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SNode {
    Date(f64),
    RegExp(String, String),
    BoxBool(bool),
    BoxNum(f64),
    BoxStr(SStr),
    BoxBigInt(String),
    ArrayBuffer(Vec<u8>),
    TypedArray(TypedArrayKind, usize, usize, usize),
    DataView(usize, usize, usize),
    Blob(Vec<u8>, String),
    File(Vec<u8>, String, String, f64),
    ImageData(f64, f64, SVal),
    Error(&'static str, String, String, Option<String>, Option<SVal>),
    Array {
        len: usize,
        dense: Vec<(usize, SVal)>,
        extra: Vec<(SStr, SVal)>,
    },
    Map(Vec<(SVal, SVal)>),
    Set(Vec<SVal>),
    Object(Vec<(SStr, SVal)>),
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
            Self::BoxStr(s) => s.byte_len(),
            Self::BoxBigInt(s) => s.len(),
            Self::ArrayBuffer(b) => b.len(),
            Self::Blob(b, m) => b.len().saturating_add(m.len()),
            Self::File(b, m, n, _) => b.len().saturating_add(m.len()).saturating_add(n.len()),
            Self::ImageData(_, _, d) => d.byte_len(),
            Self::Error(_, n, m, st, c) => n
                .len()
                .saturating_add(m.len())
                .saturating_add(st.as_ref().map_or(0, String::len))
                .saturating_add(c.as_ref().map_or(0, SVal::byte_len)),
            Self::Array { dense, extra, .. } => dense
                .iter()
                .fold(0usize, |a, (_, v)| a.saturating_add(v.byte_len()))
                .saturating_add(extra.iter().fold(0usize, |a, (k, v)| {
                    a.saturating_add(k.byte_len()).saturating_add(v.byte_len())
                })),
            Self::Map(es) => es.iter().fold(0, |a, (k, v)| {
                a.saturating_add(k.byte_len()).saturating_add(v.byte_len())
            }),
            Self::Set(es) => es.iter().fold(0, |a, v| a.saturating_add(v.byte_len())),
            Self::Object(es) => es.iter().fold(0, |a, (k, v)| {
                a.saturating_add(k.byte_len()).saturating_add(v.byte_len())
            }),
        }
    }
}

/// Realm-independent structured-clone value graph preserving cycles and shared buffers.
#[derive(Clone, Debug, PartialEq)]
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

pub(super) fn clone_err(vm: &mut Vm, msg: &str) -> EcmaError {
    throw_dom_exception(vm, "DataCloneError", msg)
}

/// Ensure pristine internal structured-clone helpers exist without adding any global property.
pub(super) fn ensure_helpers(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CloneHelpersRoot>(vm).copied() {
        return Ok(root.0);
    }
    let val = vm.eval_source(CLONE_HELPERS_SRC)?;
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("failed to initialize structured clone helpers"))?;
    if root_clone_helpers(vm, handle) {
        set_vm_data(vm, CloneHelpersRoot(handle));
    }
    Ok(handle)
}

pub(super) fn call_h(vm: &mut Vm, h: Handle, name: &str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let f = get_prop(vm, h, name)?;
    vm.call_value(f, JsValue::from_handle(h), args)
}

pub(super) struct TransferList {
    pub(super) buffers: Vec<Handle>,
    pub(super) ports: Vec<Handle>,
    pub(super) streams: Vec<Handle>,
}

enum StreamKind {
    Readable,
    Writable,
    Transform,
}

fn detect_stream_kind(vm: &mut Vm, h: Handle) -> Option<StreamKind> {
    let has_host = vm.heap.obj(h).is_some_and(|o| o.has_host_data());
    if has_host {
        let locked = vm.get_property(JsValue::from_handle(h), "locked").ok()?;
        if !locked.is_undefined() {
            if vm
                .get_property(JsValue::from_handle(h), "getReader")
                .is_ok_and(|v| !v.is_undefined())
            {
                return Some(StreamKind::Readable);
            }
            if vm
                .get_property(JsValue::from_handle(h), "getWriter")
                .is_ok_and(|v| !v.is_undefined())
            {
                return Some(StreamKind::Writable);
            }
        }
        return None;
    }
    let readable = vm
        .get_property(JsValue::from_handle(h), "readable")
        .ok()
        .and_then(|v| v.as_handle());
    let writable = vm
        .get_property(JsValue::from_handle(h), "writable")
        .ok()
        .and_then(|v| v.as_handle());
    if let (Some(r), Some(w)) = (readable, writable)
        && matches!(detect_stream_kind(vm, r), Some(StreamKind::Readable))
        && matches!(detect_stream_kind(vm, w), Some(StreamKind::Writable))
    {
        return Some(StreamKind::Transform);
    }
    None
}

fn is_stream_locked(vm: &mut Vm, h: Handle, kind: &StreamKind) -> bool {
    match kind {
        StreamKind::Readable | StreamKind::Writable => vm
            .get_property(JsValue::from_handle(h), "locked")
            .ok()
            .is_some_and(|v| vm.is_truthy(v)),
        StreamKind::Transform => {
            let r_locked = vm
                .get_property(JsValue::from_handle(h), "readable")
                .ok()
                .and_then(|v| v.as_handle())
                .is_some_and(|rh| is_stream_locked(vm, rh, &StreamKind::Readable));
            let w_locked = vm
                .get_property(JsValue::from_handle(h), "writable")
                .ok()
                .and_then(|v| v.as_handle())
                .is_some_and(|wh| is_stream_locked(vm, wh, &StreamKind::Writable));
            r_locked || w_locked
        }
    }
}

fn lock_stream_for_transfer(vm: &mut Vm, h: Handle, kind: &StreamKind) -> EcmaResult<()> {
    match kind {
        StreamKind::Readable => {
            if let Ok(get_reader) = vm.get_property(JsValue::from_handle(h), "getReader") {
                let _ = vm.call_value(get_reader, JsValue::from_handle(h), &[])?;
            }
        }
        StreamKind::Writable => {
            if let Ok(get_writer) = vm.get_property(JsValue::from_handle(h), "getWriter") {
                let _ = vm.call_value(get_writer, JsValue::from_handle(h), &[])?;
            }
        }
        StreamKind::Transform => {
            if let Some(rh) = vm
                .get_property(JsValue::from_handle(h), "readable")
                .ok()
                .and_then(|v| v.as_handle())
            {
                lock_stream_for_transfer(vm, rh, &StreamKind::Readable)?;
            }
            if let Some(wh) = vm
                .get_property(JsValue::from_handle(h), "writable")
                .ok()
                .and_then(|v| v.as_handle())
            {
                lock_stream_for_transfer(vm, wh, &StreamKind::Writable)?;
            }
        }
    }
    Ok(())
}

pub(super) fn parse_transfer_list(
    vm: &mut Vm,
    helpers: Handle,
    transfer_val: JsValue,
    allow_ports: bool,
) -> EcmaResult<TransferList> {
    if transfer_val.is_nullish() {
        return Ok(TransferList {
            buffers: Vec::new(),
            ports: Vec::new(),
            streams: Vec::new(),
        });
    }
    let items = collect_iterable(vm, helpers, transfer_val)?;
    let mut seen = HashSet::with_capacity(items.len());
    let (mut buffers, mut ports, mut streams) = (Vec::new(), Vec::new(), Vec::new());
    for item in items {
        let Some(th) = item.as_handle() else {
            return Err(clone_err(vm, "Value could not be transferred."));
        };
        if let Some(ab) = vm.heap.array_buffer(th) {
            if ab.detached {
                return Err(clone_err(vm, "ArrayBuffer in transfer list is detached."));
            }
            if !seen.insert(th) {
                return Err(clone_err(vm, "Duplicate transferable in transfer list."));
            }
            buffers.push(th);
        } else if is_message_port(vm, th) {
            if !allow_ports {
                return Err(clone_err(vm, "MessagePort cannot be serialized here."));
            }
            if is_port_detached(vm, th) {
                return Err(clone_err(vm, "MessagePort in transfer list is detached."));
            }
            if !seen.insert(th) {
                return Err(clone_err(vm, "Duplicate transferable in transfer list."));
            }
            ports.push(th);
        } else if let Some(kind) = detect_stream_kind(vm, th) {
            if is_stream_locked(vm, th, &kind) {
                return Err(clone_err(vm, "Cannot transfer a locked stream."));
            }
            if !seen.insert(th) {
                return Err(clone_err(vm, "Duplicate transferable in transfer list."));
            }
            lock_stream_for_transfer(vm, th, &kind)?;
            streams.push(th);
        } else {
            return Err(clone_err(vm, "Object is not transferable."));
        }
    }
    Ok(TransferList {
        buffers,
        ports,
        streams,
    })
}

fn collect_iterable(vm: &mut Vm, helpers: Handle, iterable: JsValue) -> EcmaResult<Vec<JsValue>> {
    let Some(ih) = iterable.as_handle() else {
        return Err(type_error("Transfer list must be iterable."));
    };
    let iter = call_h(vm, helpers, "getIter", &[iterable])?;
    if iter.is_nullish() {
        return vm
            .heap
            .array(ih)
            .map(|a| a.to_vec())
            .ok_or_else(|| type_error("Transfer list must be iterable."));
    }
    let Some(iter_h) = iter.as_handle() else {
        return Err(type_error("Transfer list iterator must be an object."));
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, iter);
    let mut out = Vec::new();
    let res = (|| -> EcmaResult<()> {
        let next_fn = get_prop(vm, iter_h, "next")?;
        push_gc_root(vm, next_fn);
        loop {
            let step = vm.call_value(next_fn, iter, &[])?;
            let Some(step_h) = step.as_handle() else {
                return Err(type_error("Iterator result is not an object."));
            };
            let done_v = get_prop(vm, step_h, "done")?;
            if vm.is_truthy(done_v) {
                break;
            }
            let val = get_prop(vm, step_h, "value")?;
            push_gc_root(vm, val);
            out.push(val);
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res.map(|()| out)
}

pub(super) fn is_non_cloneable_global(vm: &Vm, h: Handle) -> bool {
    vm.host_data::<crate::js::element::ElementWrapperData>(h)
        .is_some()
        || vm
            .host_data::<crate::js::element::ElementHandle>(h)
            .is_some()
        || vm
            .host_data::<crate::js::iframe::ChildWindowHandle>(h)
            .is_some()
        || vm.get_global("window").and_then(|v| v.as_handle()) == Some(h)
        || vm.get_global("document").and_then(|v| v.as_handle()) == Some(h)
}

pub(super) fn detect_error_kind(vm: &mut Vm, handle: Handle) -> Option<&'static str> {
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

pub(super) enum BrandKind {
    Date(f64),
    Bool(bool),
    Num(f64),
    Str(Handle),
    BigInt(Handle),
    Symbol,
}

pub(super) fn inspect_brand(
    vm: &mut Vm,
    helpers: Handle,
    val: JsValue,
) -> EcmaResult<Option<BrandKind>> {
    let res = call_h(vm, helpers, "brand", &[val])?;
    let Some(items) = res
        .as_handle()
        .and_then(|h| vm.heap.array(h))
        .map(|a| a.to_vec())
    else {
        return Ok(None);
    };
    let tag = items
        .first()
        .copied()
        .and_then(JsValue::as_number)
        .unwrap_or(0.0) as i32;
    if tag == 6 {
        return Ok(Some(BrandKind::Symbol));
    }
    let Some(&inner) = items.get(1) else {
        return Ok(None);
    };
    Ok(match tag {
        1 => Some(BrandKind::Date(vm.to_number(inner))),
        2 => Some(BrandKind::Bool(inner.as_bool().unwrap_or(false))),
        3 => Some(BrandKind::Num(vm.to_number(inner))),
        4 => inner.as_handle().map(BrandKind::Str),
        5 => inner.as_handle().map(BrandKind::BigInt),
        _ => None,
    })
}

type RawProp = (PropertyKey, Option<JsValue>, Option<JsValue>);

fn resolve_raw_props(
    vm: &mut Vm,
    h: Handle,
    raw: Vec<RawProp>,
) -> EcmaResult<Vec<(PropertyKey, JsValue)>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let receiver = JsValue::from_handle(h);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, receiver);
    let mut out = Vec::with_capacity(raw.len());
    let res = (|| -> EcmaResult<()> {
        for (k, data_v, getter) in raw {
            let v = if let Some(val) = data_v {
                val
            } else if let Some(g) = getter {
                let gv = vm.call_value(g, receiver, &[])?;
                push_gc_root(vm, gv);
                gv
            } else {
                js_undef()
            };
            out.push((k, v));
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res.map(|()| out)
}

/// Read own enumerable non-symbol, non-private properties of `h`, invoking getters.
pub(super) fn read_own_enumerable_props(
    vm: &mut Vm,
    h: Handle,
) -> EcmaResult<Vec<(PropertyKey, JsValue)>> {
    let raw: Vec<RawProp> = {
        let Some(obj) = vm.heap.obj(h) else {
            return Ok(Vec::new());
        };
        if let Some(dict) = obj.dict() {
            dict.entries
                .iter()
                .filter_map(|(k, v, d)| {
                    if k.is_private() || k.is_symbol() {
                        return None;
                    }
                    let desc = d.unwrap_or_else(PropertyDescriptor::data_default);
                    if !desc.attrs.enumerable {
                        return None;
                    }
                    match desc.kind {
                        ecmar::PropertyKind::Data => Some((*k, Some(*v), None)),
                        ecmar::PropertyKind::Accessor { getter, .. } => Some((*k, None, getter)),
                    }
                })
                .collect()
        } else {
            let shape = obj.shape();
            vm.shapes
                .keys(shape)
                .iter()
                .enumerate()
                .filter_map(|(i, k)| {
                    if k.is_private() || k.is_symbol() {
                        return None;
                    }
                    let slot = i as u32;
                    let attrs = vm.shapes.slot_attrs(shape, slot);
                    if !attrs.enumerable() {
                        return None;
                    }
                    if attrs.is_accessor() {
                        Some((*k, None, obj.accessor(slot).and_then(|p| p.getter)))
                    } else {
                        Some((*k, obj.slot(slot), None))
                    }
                })
                .collect()
        }
    };
    resolve_raw_props(vm, h, raw)
}

/// Read logical length and extra own enumerable non-index properties of an Array.
pub(super) fn read_array_extras(
    vm: &mut Vm,
    h: Handle,
    dense_len: usize,
) -> EcmaResult<(usize, Vec<(PropertyKey, JsValue)>)> {
    let Ok(snap) = vm.own_property_snapshot(h) else {
        return Ok((dense_len, Vec::new()));
    };
    let mut logical_len = dense_len;
    let mut raw = Vec::new();
    for &(k, v, desc) in snap.entries() {
        if k.is_private() {
            continue;
        }
        if k.is_symbol() {
            if vm.shapes.key_name(k) == SPARSE_LEN_KEY
                && let Some(n) = v.as_number()
                && n >= 0.0
            {
                logical_len = n as usize;
            }
            continue;
        }
        if k.is_index() || !desc.attrs.enumerable {
            continue;
        }
        match desc.kind {
            ecmar::PropertyKind::Data => raw.push((k, Some(v), None)),
            ecmar::PropertyKind::Accessor { getter, .. } => raw.push((k, None, getter)),
        }
    }
    Ok((logical_len, resolve_raw_props(vm, h, raw)?))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    #[test]
    fn structured_clone_transfers_unlocked_stream_and_rejects_locked() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const out = [];
            const rs = new ReadableStream();
            structuredClone(rs, { transfer: [rs] });
            out.push('unlocked:' + rs.locked);
            try {
                structuredClone(rs, { transfer: [rs] });
                out.push('locked:no-throw');
            } catch (e) {
                out.push('locked:' + e.name);
            }
            const rs2 = new ReadableStream();
            try {
                structuredClone(rs2, { transfer: [rs2, rs2] });
                out.push('dup:no-throw');
            } catch (e) {
                out.push('dup:' + e.name);
            }
            document.getElementById('out').textContent = out.join('|');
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
            "unlocked:true|locked:DataCloneError|dup:DataCloneError"
        );
    }
}
