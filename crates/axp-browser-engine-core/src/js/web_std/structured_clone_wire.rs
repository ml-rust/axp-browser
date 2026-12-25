//! Lossless JSON wire encoding for [`SerializedValue`] across OOPIF renderer processes.

use ecmar::heap::TypedArrayKind;
use serde::{Deserialize, Serialize};

use super::structured_clone::{SNode, SStr, SVal, SerializedValue};

#[derive(Serialize, Deserialize)]
enum WireSStr {
    U8(String),
    U16(Vec<u16>),
}

#[derive(Serialize, Deserialize)]
enum WireSVal {
    Undef,
    Null,
    Bool(bool),
    NumBits(u64),
    Str(WireSStr),
    BigInt(String),
    Node(usize),
}

#[derive(Serialize, Deserialize)]
enum WireSNode {
    Date(u64),
    RegExp(String, String),
    BoxBool(bool),
    BoxNum(u64),
    BoxStr(WireSStr),
    BoxBigInt(String),
    ArrayBuffer(Vec<u8>),
    TypedArray(u8, usize, usize, usize),
    DataView(usize, usize, usize),
    Blob(Vec<u8>, String),
    File(Vec<u8>, String, String, u64),
    ImageData(u64, u64, WireSVal),
    Error(String, String, String, Option<String>, Option<WireSVal>),
    Array {
        len: usize,
        dense: Vec<(usize, WireSVal)>,
        extra: Vec<(WireSStr, WireSVal)>,
    },
    Map(Vec<(WireSVal, WireSVal)>),
    Set(Vec<WireSVal>),
    Object(Vec<(WireSStr, WireSVal)>),
}

#[derive(Serialize, Deserialize)]
struct WireSerializedValue {
    root: WireSVal,
    nodes: Vec<WireSNode>,
}

fn ta_to_u8(kind: TypedArrayKind) -> u8 {
    match kind {
        TypedArrayKind::Int8 => 0,
        TypedArrayKind::Uint8 => 1,
        TypedArrayKind::Uint8Clamped => 2,
        TypedArrayKind::Int16 => 3,
        TypedArrayKind::Uint16 => 4,
        TypedArrayKind::Int32 => 5,
        TypedArrayKind::Uint32 => 6,
        TypedArrayKind::Float16 => 7,
        TypedArrayKind::Float32 => 8,
        TypedArrayKind::Float64 => 9,
        TypedArrayKind::BigInt64 => 10,
        TypedArrayKind::BigUint64 => 11,
    }
}

fn ta_from_u8(tag: u8) -> Option<TypedArrayKind> {
    match tag {
        0 => Some(TypedArrayKind::Int8),
        1 => Some(TypedArrayKind::Uint8),
        2 => Some(TypedArrayKind::Uint8Clamped),
        3 => Some(TypedArrayKind::Int16),
        4 => Some(TypedArrayKind::Uint16),
        5 => Some(TypedArrayKind::Int32),
        6 => Some(TypedArrayKind::Uint32),
        7 => Some(TypedArrayKind::Float16),
        8 => Some(TypedArrayKind::Float32),
        9 => Some(TypedArrayKind::Float64),
        10 => Some(TypedArrayKind::BigInt64),
        11 => Some(TypedArrayKind::BigUint64),
        _ => None,
    }
}

fn err_tag_to_static(tag: &str) -> &'static str {
    match tag {
        "TypeError" => "TypeError",
        "RangeError" => "RangeError",
        "SyntaxError" => "SyntaxError",
        "ReferenceError" => "ReferenceError",
        "URIError" => "URIError",
        "EvalError" => "EvalError",
        "DOMException" => "DOMException",
        _ => "Error",
    }
}

fn sstr_to_wire(s: &SStr) -> WireSStr {
    match s {
        SStr::Utf8(v) => WireSStr::U8(v.clone()),
        SStr::Utf16(v) => WireSStr::U16(v.clone()),
    }
}

fn sstr_from_wire(s: WireSStr) -> SStr {
    match s {
        WireSStr::U8(v) => SStr::Utf8(v),
        WireSStr::U16(v) => SStr::Utf16(v),
    }
}

fn sval_to_wire(v: &SVal) -> WireSVal {
    match v {
        SVal::Undef => WireSVal::Undef,
        SVal::Null => WireSVal::Null,
        SVal::Bool(b) => WireSVal::Bool(*b),
        SVal::Num(n) => WireSVal::NumBits(n.to_bits()),
        SVal::Str(s) => WireSVal::Str(sstr_to_wire(s)),
        SVal::BigInt(s) => WireSVal::BigInt(s.clone()),
        SVal::Node(i) => WireSVal::Node(*i),
    }
}

fn sval_from_wire(v: WireSVal) -> SVal {
    match v {
        WireSVal::Undef => SVal::Undef,
        WireSVal::Null => SVal::Null,
        WireSVal::Bool(b) => SVal::Bool(b),
        WireSVal::NumBits(bits) => SVal::Num(f64::from_bits(bits)),
        WireSVal::Str(s) => SVal::Str(sstr_from_wire(s)),
        WireSVal::BigInt(s) => SVal::BigInt(s),
        WireSVal::Node(i) => SVal::Node(i),
    }
}

fn snode_to_wire(n: &SNode) -> WireSNode {
    match n {
        SNode::Date(ms) => WireSNode::Date(ms.to_bits()),
        SNode::RegExp(src, flags) => WireSNode::RegExp(src.clone(), flags.clone()),
        SNode::BoxBool(b) => WireSNode::BoxBool(*b),
        SNode::BoxNum(v) => WireSNode::BoxNum(v.to_bits()),
        SNode::BoxStr(s) => WireSNode::BoxStr(sstr_to_wire(s)),
        SNode::BoxBigInt(s) => WireSNode::BoxBigInt(s.clone()),
        SNode::ArrayBuffer(b) => WireSNode::ArrayBuffer(b.clone()),
        SNode::TypedArray(k, b, off, len) => WireSNode::TypedArray(ta_to_u8(*k), *b, *off, *len),
        SNode::DataView(b, off, len) => WireSNode::DataView(*b, *off, *len),
        SNode::Blob(b, mime) => WireSNode::Blob(b.clone(), mime.clone()),
        SNode::File(b, mime, name, lm) => {
            WireSNode::File(b.clone(), mime.clone(), name.clone(), lm.to_bits())
        }
        SNode::ImageData(w, h, data) => {
            WireSNode::ImageData(w.to_bits(), h.to_bits(), sval_to_wire(data))
        }
        SNode::Error(ctor, name, msg, stack, cause) => WireSNode::Error(
            (*ctor).to_owned(),
            name.clone(),
            msg.clone(),
            stack.clone(),
            cause.as_ref().map(sval_to_wire),
        ),
        SNode::Array { len, dense, extra } => WireSNode::Array {
            len: *len,
            dense: dense.iter().map(|(i, v)| (*i, sval_to_wire(v))).collect(),
            extra: extra
                .iter()
                .map(|(k, v)| (sstr_to_wire(k), sval_to_wire(v)))
                .collect(),
        },
        SNode::Map(es) => WireSNode::Map(
            es.iter()
                .map(|(k, v)| (sval_to_wire(k), sval_to_wire(v)))
                .collect(),
        ),
        SNode::Set(es) => WireSNode::Set(es.iter().map(sval_to_wire).collect()),
        SNode::Object(es) => WireSNode::Object(
            es.iter()
                .map(|(k, v)| (sstr_to_wire(k), sval_to_wire(v)))
                .collect(),
        ),
    }
}

fn snode_from_wire(n: WireSNode) -> Option<SNode> {
    Some(match n {
        WireSNode::Date(bits) => SNode::Date(f64::from_bits(bits)),
        WireSNode::RegExp(src, flags) => SNode::RegExp(src, flags),
        WireSNode::BoxBool(b) => SNode::BoxBool(b),
        WireSNode::BoxNum(bits) => SNode::BoxNum(f64::from_bits(bits)),
        WireSNode::BoxStr(s) => SNode::BoxStr(sstr_from_wire(s)),
        WireSNode::BoxBigInt(s) => SNode::BoxBigInt(s),
        WireSNode::ArrayBuffer(b) => SNode::ArrayBuffer(b),
        WireSNode::TypedArray(k, b, off, len) => SNode::TypedArray(ta_from_u8(k)?, b, off, len),
        WireSNode::DataView(b, off, len) => SNode::DataView(b, off, len),
        WireSNode::Blob(b, mime) => SNode::Blob(b, mime),
        WireSNode::File(b, mime, name, lm) => SNode::File(b, mime, name, f64::from_bits(lm)),
        WireSNode::ImageData(w, h, data) => {
            SNode::ImageData(f64::from_bits(w), f64::from_bits(h), sval_from_wire(data))
        }
        WireSNode::Error(ctor, name, msg, stack, cause) => SNode::Error(
            err_tag_to_static(&ctor),
            name,
            msg,
            stack,
            cause.map(sval_from_wire),
        ),
        WireSNode::Array { len, dense, extra } => SNode::Array {
            len,
            dense: dense
                .into_iter()
                .map(|(i, v)| (i, sval_from_wire(v)))
                .collect(),
            extra: extra
                .into_iter()
                .map(|(k, v)| (sstr_from_wire(k), sval_from_wire(v)))
                .collect(),
        },
        WireSNode::Map(es) => SNode::Map(
            es.into_iter()
                .map(|(k, v)| (sval_from_wire(k), sval_from_wire(v)))
                .collect(),
        ),
        WireSNode::Set(es) => SNode::Set(es.into_iter().map(sval_from_wire).collect()),
        WireSNode::Object(es) => SNode::Object(
            es.into_iter()
                .map(|(k, v)| (sstr_from_wire(k), sval_from_wire(v)))
                .collect(),
        ),
    })
}

impl SerializedValue {
    /// Serialize this structured-clone value graph to JSON preserving `Map`, `Set`,
    /// `Date`, `RegExp`, `BigInt`, binary views, `NaN`/`Infinity`, and object cycles.
    pub(crate) fn to_wire_json(&self) -> String {
        let wire = WireSerializedValue {
            root: sval_to_wire(&self.root),
            nodes: self.nodes.iter().map(snode_to_wire).collect(),
        };
        serde_json::to_string(&wire).unwrap_or_else(|_| r#"{"root":"Null","nodes":[]}"#.to_owned())
    }

    /// Deserialize a structured-clone value graph produced by [`Self::to_wire_json`].
    pub(crate) fn from_wire_json(json: &str) -> Option<Self> {
        let wire: WireSerializedValue = serde_json::from_str(json).ok()?;
        let mut nodes = Vec::with_capacity(wire.nodes.len());
        for node in wire.nodes {
            nodes.push(snode_from_wire(node)?);
        }
        Some(Self {
            root: sval_from_wire(wire.root),
            nodes,
        })
    }
}
