//! Web Audio node factory helpers (`AudioBuffer`, `AudioBufferSourceNode`, `AudioWorkletNode`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_f64, define_accessor, define_method,
    define_readonly_prop, get_this_data, install_host_data_object, js_bool, js_null, js_num,
    js_undef, range_error, type_error,
};
use crate::js::webaudio::{
    AudioBufferData, BufferSourceData, NodeHandleData, attach_node_io, ctx_graph, make_audio_param,
};
use crate::js::webaudio_dsp::{
    DEFAULT_SAMPLE_RATE, MAX_AUDIO_CHANNELS, MAX_OFFLINE_FRAMES, NodeState,
};

pub(super) fn make_audio_buffer_from_channels(
    vm: &mut Vm,
    channels: Vec<Vec<f32>>,
    sample_rate: f64,
) -> EcmaResult<Handle> {
    let ch = channels.len().clamp(1, MAX_AUDIO_CHANNELS);
    let len = channels.first().map_or(1, Vec::len).max(1);
    let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        DEFAULT_SAMPLE_RATE
    };
    let duration = len as f64 / sr;
    let buf = install_host_data_object(
        vm,
        vm.object_proto(),
        AudioBufferData {
            channels: Rc::new(channels),
            sample_rate: sr,
        },
    )?;
    define_readonly_prop(vm, buf, "numberOfChannels", js_num(ch as f64))?;
    define_readonly_prop(vm, buf, "length", js_num(len as f64))?;
    define_readonly_prop(vm, buf, "sampleRate", js_num(sr))?;
    define_readonly_prop(vm, buf, "duration", js_num(duration))?;
    define_method(vm, buf, "getChannelData", Box::new(buffer_get_channel_data))?;
    Ok(buf)
}

pub(super) fn ctx_create_buffer(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let ch = arg_f64(vm, args, 0)
        .unwrap_or(1.0)
        .clamp(1.0, MAX_AUDIO_CHANNELS as f64) as usize;
    let len = arg_f64(vm, args, 1)
        .unwrap_or(1.0)
        .clamp(1.0, MAX_OFFLINE_FRAMES as f64) as usize;
    let sr = arg_f64(vm, args, 2).unwrap_or(DEFAULT_SAMPLE_RATE);
    let buf = make_audio_buffer_from_channels(vm, vec![vec![0.0f32; len]; ch], sr)?;
    Ok(JsValue::from_handle(buf))
}

fn buffer_get_channel_data(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ch = arg_f64(vm, args, 0).unwrap_or(0.0) as usize;
    let samples = {
        let d = get_this_data::<AudioBufferData>(vm, this)
            .ok_or_else(|| type_error("invalid AudioBuffer"))?;
        d.channels
            .get(ch)
            .cloned()
            .ok_or_else(|| range_error("channel index out of range"))?
    };
    let mut raw = Vec::with_capacity(samples.len() * 4);
    for s in &samples {
        raw.extend_from_slice(&s.to_le_bytes());
    }
    let ab = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: raw,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))?;
    let ta = vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Float32,
        buffer: ab,
        byte_offset: 0,
        length: samples.len(),
        auto_length: false,
    }))?;
    Ok(JsValue::from_handle(ta))
}

pub(super) fn ctx_create_buffer_source(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let graph = ctx_graph(vm, this)?;
    let buffer = Rc::new(RefCell::new(None));
    let (rate_obj, rate_cell) = make_audio_param(vm, 1.0)?;
    let looping = Rc::new(Cell::new(false));
    let start_time = Rc::new(Cell::new(0.0));
    let stop_time = Rc::new(Cell::new(None));
    let id = graph.borrow_mut().push_node(NodeState::BufferSource {
        buffer: Rc::clone(&buffer),
        playback_rate: rate_cell,
        looping: Rc::clone(&looping),
        start_time: Rc::clone(&start_time),
        stop_time: Rc::clone(&stop_time),
    });
    let node = install_host_data_object(
        vm,
        vm.object_proto(),
        BufferSourceData {
            node: NodeHandleData { id, graph },
            buffer,
            looping,
            start_time,
            stop_time,
        },
    )?;
    attach_node_io(vm, node, 0, 1)?;
    define_accessor(
        vm,
        node,
        "buffer",
        Some(Box::new(|_, _, _| Ok(js_null()))),
        Some(Box::new(|vm, this, args| {
            let val = arg(args, 0);
            let extracted = val
                .as_handle()
                .and_then(|h| vm.host_data::<AudioBufferData>(h))
                .map(|b| (Rc::clone(&b.channels), b.sample_rate));
            if let Some(d) = get_this_data::<BufferSourceData>(vm, this) {
                *d.buffer.borrow_mut() = extracted;
            }
            Ok(val)
        })),
    )?;
    define_accessor(
        vm,
        node,
        "loop",
        Some(Box::new(|vm, this, _| {
            let l = get_this_data::<BufferSourceData>(vm, this)
                .map(|d| d.looping.get())
                .unwrap_or(false);
            Ok(js_bool(l))
        })),
        Some(Box::new(|vm, this, args| {
            let l = arg_bool(vm, args, 0);
            if let Some(d) = get_this_data::<BufferSourceData>(vm, this) {
                d.looping.set(l);
            }
            Ok(js_bool(l))
        })),
    )?;
    define_readonly_prop(vm, node, "playbackRate", JsValue::from_handle(rate_obj))?;
    define_method(
        vm,
        node,
        "start",
        Box::new(|vm, this, args| {
            let when = arg_f64(vm, args, 0)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.0);
            if let Some(d) = get_this_data::<BufferSourceData>(vm, this) {
                d.start_time.set(when);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        node,
        "stop",
        Box::new(|vm, this, args| {
            let when = arg_f64(vm, args, 0)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.0);
            if let Some(d) = get_this_data::<BufferSourceData>(vm, this) {
                d.stop_time.set(Some(when));
            }
            Ok(js_undef())
        }),
    )?;
    Ok(JsValue::from_handle(node))
}

pub(super) fn audio_worklet_node_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let node = alloc_object(vm)?;
    attach_node_io(vm, node, 1, 1)?;
    let port = alloc_object(vm)?;
    define_method(vm, port, "postMessage", Box::new(|_, _, _| Ok(js_undef())))?;
    let params = alloc_array(vm, Vec::new())?;
    define_readonly_prop(vm, node, "port", JsValue::from_handle(port))?;
    define_readonly_prop(vm, node, "parameters", JsValue::from_handle(params))?;
    Ok(JsValue::from_handle(node))
}
