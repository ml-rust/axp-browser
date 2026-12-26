use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_this_data,
    install_host_data_object, js_undef, type_error,
};
use crate::js::fetch_response::alloc_uint8_array;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

use super::helpers::{bind_receiver, extract_bytes_opt, read_opt_fn};
use super::readable::{
    ReadableInner, build_readable_controller, build_readable_stream_obj, close_readable_inner,
    enqueue_into_inner, readable_ctrl_close,
};
use super::writable::{WritableInner, build_writable_obj};

const MAX_CODEC_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEFLATE_BLOCK_SIZE: usize = 65_535;

struct TransformSinkData {
    doc_id: Option<u32>,
    readable: Rc<RefCell<ReadableInner>>,
    ctrl: Handle,
    transform_fn: Option<JsValue>,
    flush_fn: Option<JsValue>,
}

impl HostData for TransformSinkData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.ctrl));
        if let Some(v) = self.transform_fn {
            visitor(v);
        }
        if let Some(v) = self.flush_fn {
            visitor(v);
        }
        if let Ok(inner) = self.readable.try_borrow() {
            inner.trace(visitor);
        }
    }
}

pub(super) fn transform_stream_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let transformer = arg(args, 0).as_handle();
    let readable_state = Rc::new(RefCell::new(ReadableInner::default()));
    let ctrl = build_readable_controller(vm, Rc::clone(&readable_state))?;
    define_method(vm, ctrl, "terminate", Box::new(readable_ctrl_close))?;
    let readable = build_readable_stream_obj(vm, Rc::clone(&readable_state))?;
    let transform_fn = read_opt_fn(vm, transformer, "transform");
    let flush_fn = read_opt_fn(vm, transformer, "flush");
    let proto = vm.object_proto();
    let sink = install_host_data_object(
        vm,
        proto,
        TransformSinkData {
            doc_id,
            readable: readable_state,
            ctrl,
            transform_fn,
            flush_fn,
        },
    )?;
    let write_host_fn = vm.alloc_host_method(Box::new(|vm, this, args| {
        let (d_id, r, c, f) = {
            let d = get_this_data::<TransformSinkData>(vm, this)
                .ok_or_else(|| type_error("invalid sink"))?;
            (d.doc_id, Rc::clone(&d.readable), d.ctrl, d.transform_fn)
        };
        if let Some(tf) = f {
            let _ = call_in_doc(
                vm,
                d_id,
                tf,
                js_undef(),
                &[arg(args, 0), JsValue::from_handle(c)],
            )?;
        } else {
            enqueue_into_inner(vm, &r, arg(args, 0))?;
        }
        Ok(js_undef())
    }))?;
    let write_fn = bind_receiver(vm, write_host_fn, sink)?;
    let close_host_fn = vm.alloc_host_method(Box::new(|vm, this, _| {
        let (d_id, r, c, f) = {
            let d = get_this_data::<TransformSinkData>(vm, this)
                .ok_or_else(|| type_error("invalid sink"))?;
            (d.doc_id, Rc::clone(&d.readable), d.ctrl, d.flush_fn)
        };
        if let Some(ff) = f {
            let _ = call_in_doc(vm, d_id, ff, js_undef(), &[JsValue::from_handle(c)])?;
        }
        close_readable_inner(vm, &r)?;
        Ok(js_undef())
    }))?;
    let close_fn = bind_receiver(vm, close_host_fn, sink)?;
    let writable = build_writable_obj(
        vm,
        Rc::new(RefCell::new(WritableInner {
            doc_id,
            locked: false,
            closed: false,
            aborted: false,
            sink: JsValue::from_handle(sink),
            write_fn: Some(write_fn),
            close_fn: Some(close_fn),
            abort_fn: None,
            controller_handle: None,
            ready_promise: None,
            closed_promise: None,
            closed_resolve: None,
            high_water_mark: 1.0,
        })),
    )?;
    if let Some(start_fn) = read_opt_fn(vm, transformer, "start") {
        let _ = call_in_doc(
            vm,
            doc_id,
            start_fn,
            arg(args, 0),
            &[JsValue::from_handle(ctrl)],
        )?;
    }
    let proto = super::helpers::transform_stream_proto(vm);
    let obj = vm.heap.alloc_object(proto)?;
    define_readonly_prop(vm, obj, "readable", JsValue::from_handle(readable))?;
    define_readonly_prop(vm, obj, "writable", JsValue::from_handle(writable))?;
    Ok(JsValue::from_handle(obj))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompressionFormat {
    Gzip,
    Deflate,
    DeflateRaw,
}

impl CompressionFormat {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "gzip" => Some(Self::Gzip),
            "deflate" => Some(Self::Deflate),
            "deflate-raw" => Some(Self::DeflateRaw),
            _ => None,
        }
    }
}

struct CodecSinkData {
    format: CompressionFormat,
    compress: bool,
    readable: Rc<RefCell<ReadableInner>>,
    buffer: RefCell<Vec<u8>>,
}

impl HostData for CodecSinkData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(inner) = self.readable.try_borrow() {
            inner.trace(visitor);
        }
    }
}

pub(super) fn compression_stream_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    build_codec_stream(vm, &arg_str(vm, args, 0), true)
}

pub(super) fn decompression_stream_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    build_codec_stream(vm, &arg_str(vm, args, 0), false)
}

fn build_codec_stream(vm: &mut Vm, fmt_str: &str, compress: bool) -> EcmaResult<JsValue> {
    let format = CompressionFormat::parse(fmt_str)
        .ok_or_else(|| type_error(&format!("Unsupported compression format `{fmt_str}`")))?;
    let readable_state = Rc::new(RefCell::new(ReadableInner::default()));
    let readable = build_readable_stream_obj(vm, Rc::clone(&readable_state))?;
    let sink = install_host_data_object(
        vm,
        vm.object_proto(),
        CodecSinkData {
            format,
            compress,
            readable: readable_state,
            buffer: RefCell::new(Vec::new()),
        },
    )?;
    let write_host_fn = vm.alloc_host_method(Box::new(|vm, this, args| {
        let bytes = extract_bytes_opt(vm, arg(args, 0))
            .ok_or_else(|| type_error("chunk must be a BufferSource"))?;
        let d =
            get_this_data::<CodecSinkData>(vm, this).ok_or_else(|| type_error("invalid sink"))?;
        let mut buf = d
            .buffer
            .try_borrow_mut()
            .map_err(|_| type_error("codec buffer busy"))?;
        if buf.len().saturating_add(bytes.len()) > MAX_CODEC_BYTES {
            return Err(type_error("CompressionStream quota exceeded"));
        }
        buf.extend_from_slice(&bytes);
        Ok(js_undef())
    }))?;
    let write_fn = bind_receiver(vm, write_host_fn, sink)?;
    let close_host_fn = vm.alloc_host_method(Box::new(|vm, this, _| {
        let (fmt, comp, r, input) = {
            let d = get_this_data::<CodecSinkData>(vm, this)
                .ok_or_else(|| type_error("invalid sink"))?;
            let input = d
                .buffer
                .try_borrow_mut()
                .map_err(|_| type_error("codec buffer busy"))?
                .split_off(0);
            (d.format, d.compress, Rc::clone(&d.readable), input)
        };
        let out = if comp {
            compress_bytes(&input, fmt)
        } else {
            decompress_bytes(&input, fmt).map_err(|m| type_error(&m))?
        };
        let ta = alloc_uint8_array(vm, out)?;
        enqueue_into_inner(vm, &r, JsValue::from_handle(ta))?;
        close_readable_inner(vm, &r)?;
        Ok(js_undef())
    }))?;
    let close_fn = bind_receiver(vm, close_host_fn, sink)?;
    let writable = build_writable_obj(
        vm,
        Rc::new(RefCell::new(WritableInner {
            doc_id: active_doc_id(vm),
            locked: false,
            closed: false,
            aborted: false,
            sink: JsValue::from_handle(sink),
            write_fn: Some(write_fn),
            close_fn: Some(close_fn),
            abort_fn: None,
            controller_handle: None,
            ready_promise: None,
            closed_promise: None,
            closed_resolve: None,
            high_water_mark: 1.0,
        })),
    )?;
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "readable", JsValue::from_handle(readable))?;
    define_readonly_prop(vm, obj, "writable", JsValue::from_handle(writable))?;
    Ok(JsValue::from_handle(obj))
}

fn compress_bytes(input: &[u8], format: CompressionFormat) -> Vec<u8> {
    let mut out = Vec::new();
    match format {
        CompressionFormat::Gzip => {
            out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0xff]);
            write_stored_blocks(input, &mut out);
            out.extend_from_slice(&crc32(input).to_le_bytes());
            out.extend_from_slice(&(input.len() as u32).to_le_bytes());
        }
        CompressionFormat::Deflate => {
            out.extend_from_slice(&[0x78, 0x01]);
            write_stored_blocks(input, &mut out);
            out.extend_from_slice(&adler32(input).to_be_bytes());
        }
        CompressionFormat::DeflateRaw => write_stored_blocks(input, &mut out),
    }
    out
}

fn write_stored_blocks(input: &[u8], out: &mut Vec<u8>) {
    if input.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
        return;
    }
    let chunks: Vec<&[u8]> = input.chunks(MAX_DEFLATE_BLOCK_SIZE).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let len = chunk.len() as u16;
        out.push(u8::from(i + 1 == chunks.len()));
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
}

fn decompress_bytes(input: &[u8], format: CompressionFormat) -> Result<Vec<u8>, String> {
    match format {
        CompressionFormat::Gzip => {
            if input.len() < 18 || input[0] != 0x1f || input[1] != 0x8b || input[2] != 0x08 {
                return Err("invalid gzip header".to_owned());
            }
            let end = input.len() - 8;
            let raw = read_stored_blocks(&input[10..end])?;
            let exp =
                u32::from_le_bytes([input[end], input[end + 1], input[end + 2], input[end + 3]]);
            if crc32(&raw) != exp {
                return Err("gzip CRC32 mismatch".to_owned());
            }
            Ok(raw)
        }
        CompressionFormat::Deflate => {
            if input.len() < 6 || (input[0] & 0x0f) != 8 {
                return Err("invalid zlib header".to_owned());
            }
            let end = input.len() - 4;
            let raw = read_stored_blocks(&input[2..end])?;
            let exp =
                u32::from_be_bytes([input[end], input[end + 1], input[end + 2], input[end + 3]]);
            if adler32(&raw) != exp {
                return Err("zlib Adler-32 mismatch".to_owned());
            }
            Ok(raw)
        }
        CompressionFormat::DeflateRaw => read_stored_blocks(input),
    }
}

fn read_stored_blocks(input: &[u8]) -> Result<Vec<u8>, String> {
    let (mut pos, mut out) = (0usize, Vec::new());
    loop {
        if pos + 5 > input.len() {
            return Err("truncated deflate block".to_owned());
        }
        let hdr = input[pos];
        if ((hdr >> 1) & 0b11) != 0 {
            return Err("unsupported deflate block type".to_owned());
        }
        let len = u16::from_le_bytes([input[pos + 1], input[pos + 2]]);
        let nlen = u16::from_le_bytes([input[pos + 3], input[pos + 4]]);
        pos += 5;
        if len != !nlen {
            return Err("invalid deflate length check".to_owned());
        }
        let n = len as usize;
        if pos + n > input.len() {
            return Err("truncated deflate payload".to_owned());
        }
        if out.len().saturating_add(n) > MAX_CODEC_BYTES {
            return Err("decompressed output exceeds quota".to_owned());
        }
        out.extend_from_slice(&input[pos..pos + n]);
        pos += n;
        if (hdr & 1) != 0 {
            break;
        }
    }
    Ok(out)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::streams::install_streams_apis;
    use ecmar::Realm;

    fn setup() -> Realm {
        let mut realm = Realm::new().unwrap();
        let win = alloc_object(realm.vm_mut()).unwrap();
        install_streams_apis(realm.vm_mut(), win).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn readable_stream_enqueue_read_and_tee() {
        let mut realm = setup();
        let out = realm.eval(r#"
            let out = [];
            const s = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); } });
            const [b1, b2] = s.tee();
            const r1 = b1.getReader();
            r1.read().then(x => out.push('1:' + x.value));
            r1.read().then(x => out.push('1:' + x.value));
            r1.read().then(x => out.push('1done:' + x.done));
            b2.getReader().read().then(x => out.push('2:' + x.value));
            out;
        "#).unwrap();
        let _ = realm.drain_microtasks();
        assert_eq!(realm.format_value(out), "1:a,1:b,1done:true,2:a");
    }

    #[test]
    fn transform_stream_and_pipe_through() {
        let mut realm = setup();
        let _ = realm.eval(r#"
            let got = '';
            const src = new ReadableStream({ start(c) { c.enqueue(2); c.enqueue(3); c.close(); } });
            const double = new TransformStream({ transform(chunk, ctrl) { ctrl.enqueue(chunk * 10); } });
            const r = src.pipeThrough(double).getReader();
            r.read().then(x => got += x.value + ',');
            r.read().then(x => got += x.value);
        "#).unwrap();
        let _ = realm.drain_microtasks();
        let out = realm.eval("got").unwrap();
        assert_eq!(realm.format_value(out), "20,30");
    }

    #[test]
    fn writable_and_transform_stream_instanceof() {
        let mut realm = setup();
        let out = realm
            .eval(
                r#"
                const ws = new WritableStream();
                const ts = new TransformStream();
                [
                    ws instanceof WritableStream,
                    ts instanceof TransformStream,
                    ts.readable instanceof ReadableStream,
                    ts.writable instanceof WritableStream,
                ].join(',');
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "true,true,true,true");
    }

    #[test]
    fn compression_round_trip_all_formats() {
        let payload = b"Hello AXP Streams compression round-trip!";
        for fmt in [
            CompressionFormat::Gzip,
            CompressionFormat::Deflate,
            CompressionFormat::DeflateRaw,
        ] {
            let compressed = compress_bytes(payload, fmt);
            assert_eq!(
                decompress_bytes(&compressed, fmt).unwrap().as_slice(),
                payload
            );
        }
    }
}
