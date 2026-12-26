//! Web Audio API (`AudioContext`, `OfflineAudioContext`, `GainNode`, `AnalyserNode`,
//! `BiquadFilterNode`, `OscillatorNode`, `AudioBuffer`, `AudioBufferSourceNode`,
//! `AudioWorkletNode`) for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

#[cfg(test)]
use crate::js::ecmar_rt::alloc_object;
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, install_host_data_object, js_num, js_str, js_undef, make_resolved_promise,
    range_error, set_prop, type_error,
};
use crate::js::webaudio_dsp::{
    AudioGraph, DEFAULT_SAMPLE_RATE, MAX_AUDIO_CHANNELS, MAX_OFFLINE_FRAMES, NodeState,
    RenderConfig, SharedAudioChannels, SharedBufferSlot, render_audio_graph,
};
use crate::js::webaudio_nodes::{
    audio_worklet_node_ctor, ctx_create_buffer, ctx_create_buffer_source,
    make_audio_buffer_from_channels,
};

macro_rules! impl_host_data {
    ($($ty:ty),+ $(,)?) => {$(
        impl HostData for $ty {
            fn as_any(&self) -> &dyn Any { self }
            fn as_any_mut(&mut self) -> &mut dyn Any { self }
        }
    )+};
}

#[derive(Clone)]
struct AudioParamData(Rc<Cell<f64>>);

#[derive(Clone)]
pub(super) struct AudioBufferData {
    pub(super) channels: SharedAudioChannels,
    pub(super) sample_rate: f64,
}

struct AudioCtxState {
    sample_rate: f64,
    current_time: Cell<f64>,
    state: RefCell<String>,
    channels: usize,
    length: usize,
    worklet_modules: RefCell<Vec<String>>,
    graph: Rc<RefCell<AudioGraph>>,
}

#[derive(Clone)]
struct AudioCtxData(Rc<AudioCtxState>);

#[derive(Clone)]
pub(super) struct NodeHandleData {
    pub(super) id: usize,
    pub(super) graph: Rc<RefCell<AudioGraph>>,
}

struct AnalyserData {
    node: NodeHandleData,
    fft_size: Rc<Cell<u32>>,
    samples: Rc<RefCell<Vec<f32>>>,
}

struct OscData {
    node: NodeHandleData,
    waveform: Rc<RefCell<String>>,
    start_time: Rc<Cell<f64>>,
    stop_time: Rc<Cell<Option<f64>>>,
}

pub(super) struct BufferSourceData {
    pub(super) node: NodeHandleData,
    pub(super) buffer: SharedBufferSlot,
    pub(super) looping: Rc<Cell<bool>>,
    pub(super) start_time: Rc<Cell<f64>>,
    pub(super) stop_time: Rc<Cell<Option<f64>>>,
}

struct BiquadData {
    node: NodeHandleData,
    filter_type: Rc<RefCell<String>>,
}

impl_host_data!(
    AudioParamData,
    AudioBufferData,
    AudioCtxData,
    NodeHandleData,
    AnalyserData,
    OscData,
    BufferSourceData,
    BiquadData,
);

fn node_id_of(vm: &Vm, val: JsValue) -> Option<NodeHandleData> {
    let h = val.as_handle()?;
    if let Some(d) = vm.host_data::<NodeHandleData>(h) {
        return Some(d.clone());
    }
    if let Some(d) = vm.host_data::<AnalyserData>(h) {
        return Some(d.node.clone());
    }
    if let Some(d) = vm.host_data::<OscData>(h) {
        return Some(d.node.clone());
    }
    if let Some(d) = vm.host_data::<BufferSourceData>(h) {
        return Some(d.node.clone());
    }
    vm.host_data::<BiquadData>(h).map(|d| d.node.clone())
}

/// Register Web Audio API constructors on `window` and global scope.
pub(crate) fn install_webaudio_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for (name, ctor) in [
        (
            "AudioContext",
            Box::new(audio_context_ctor) as ecmar::HostMethodFn,
        ),
        (
            "OfflineAudioContext",
            Box::new(offline_audio_context_ctor) as ecmar::HostMethodFn,
        ),
        (
            "AudioWorkletNode",
            Box::new(audio_worklet_node_ctor) as ecmar::HostMethodFn,
        ),
    ] {
        let (h, proto) = vm.create_constructor(ctor)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        let val = JsValue::from_handle(h);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn new_ctx_state(
    sample_rate: f64,
    state: &str,
    channels: usize,
    length: usize,
) -> Rc<AudioCtxState> {
    Rc::new(AudioCtxState {
        sample_rate,
        current_time: Cell::new(0.0),
        state: RefCell::new(state.to_owned()),
        channels,
        length,
        worklet_modules: RefCell::new(Vec::new()),
        graph: Rc::new(RefCell::new(AudioGraph::new())),
    })
}

fn audio_context_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let sample_rate = arg(args, 0)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "sampleRate").ok())
        .map(|v| vm.to_number(v))
        .filter(|sr| sr.is_finite() && *sr > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let state = new_ctx_state(sample_rate, "running", 2, 0);
    Ok(JsValue::from_handle(build_audio_ctx_obj(vm, state, false)?))
}

fn offline_audio_context_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (channels, length, sample_rate) = if let Some(opts) = arg(args, 0).as_handle() {
        (
            get_prop(vm, opts, "numberOfChannels")
                .map(|v| vm.to_number(v).clamp(1.0, MAX_AUDIO_CHANNELS as f64) as usize)
                .unwrap_or(1),
            get_prop(vm, opts, "length")
                .map(|v| vm.to_number(v).clamp(1.0, MAX_OFFLINE_FRAMES as f64) as usize)
                .unwrap_or(1),
            match get_prop(vm, opts, "sampleRate") {
                Ok(v) => {
                    let n = vm.to_number(v);
                    if n.is_finite() && n > 0.0 {
                        n
                    } else {
                        DEFAULT_SAMPLE_RATE
                    }
                }
                Err(_) => DEFAULT_SAMPLE_RATE,
            },
        )
    } else {
        let ch = arg_f64(vm, args, 0)
            .unwrap_or(1.0)
            .clamp(1.0, MAX_AUDIO_CHANNELS as f64) as usize;
        let len = arg_f64(vm, args, 1)
            .unwrap_or(1.0)
            .clamp(1.0, MAX_OFFLINE_FRAMES as f64) as usize;
        let sr = arg_f64(vm, args, 2)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(DEFAULT_SAMPLE_RATE);
        (ch, len, sr)
    };
    let state = new_ctx_state(sample_rate, "suspended", channels, length);
    Ok(JsValue::from_handle(build_audio_ctx_obj(vm, state, true)?))
}

fn build_audio_ctx_obj(
    vm: &mut Vm,
    state: Rc<AudioCtxState>,
    is_offline: bool,
) -> EcmaResult<Handle> {
    let dest_data = NodeHandleData {
        id: 0,
        graph: Rc::clone(&state.graph),
    };
    let dest = install_host_data_object(vm, vm.object_proto(), dest_data)?;
    attach_node_io(vm, dest, 1, 0)?;

    let worklet = install_host_data_object(vm, vm.object_proto(), AudioCtxData(Rc::clone(&state)))?;
    define_method(vm, worklet, "addModule", Box::new(worklet_add_module))?;

    let sample_rate = state.sample_rate;
    let length = state.length;
    let obj = install_host_data_object(vm, vm.object_proto(), AudioCtxData(state))?;
    define_readonly_prop(vm, obj, "sampleRate", js_num(sample_rate))?;
    define_readonly_prop(vm, obj, "destination", JsValue::from_handle(dest))?;
    define_readonly_prop(vm, obj, "audioWorklet", JsValue::from_handle(worklet))?;
    define_accessor(
        vm,
        obj,
        "currentTime",
        Some(Box::new(ctx_current_time)),
        None,
    )?;
    define_accessor(vm, obj, "state", Some(Box::new(ctx_state)), None)?;
    for (name, f) in [
        (
            "createGain",
            Box::new(ctx_create_gain) as ecmar::HostMethodFn,
        ),
        ("createAnalyser", Box::new(ctx_create_analyser)),
        ("createBiquadFilter", Box::new(ctx_create_biquad)),
        ("createOscillator", Box::new(ctx_create_oscillator)),
        ("createBuffer", Box::new(ctx_create_buffer)),
        ("createBufferSource", Box::new(ctx_create_buffer_source)),
        ("resume", Box::new(ctx_resume)),
        ("suspend", Box::new(ctx_suspend)),
        ("close", Box::new(ctx_close)),
    ] {
        define_method(vm, obj, name, f)?;
    }
    if is_offline {
        define_readonly_prop(vm, obj, "length", js_num(length as f64))?;
        define_method(vm, obj, "startRendering", Box::new(ctx_start_rendering))?;
    }
    Ok(obj)
}

pub(super) fn attach_node_io(
    vm: &mut Vm,
    node: Handle,
    inputs: u32,
    outputs: u32,
) -> EcmaResult<()> {
    define_readonly_prop(vm, node, "numberOfInputs", js_num(f64::from(inputs)))?;
    define_readonly_prop(vm, node, "numberOfOutputs", js_num(f64::from(outputs)))?;
    define_method(vm, node, "connect", Box::new(node_connect))?;
    define_method(vm, node, "disconnect", Box::new(node_disconnect))?;
    Ok(())
}

fn node_connect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let dest = arg(args, 0);
    if let (Some(src_n), Some(dst_n)) = (node_id_of(vm, this), node_id_of(vm, dest))
        && Rc::ptr_eq(&src_n.graph, &dst_n.graph)
    {
        src_n.graph.borrow_mut().connect(src_n.id, dst_n.id);
    }
    Ok(dest)
}

fn node_disconnect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(src_n) = node_id_of(vm, this) {
        let target = node_id_of(vm, arg(args, 0)).map(|d| d.id);
        src_n.graph.borrow_mut().disconnect(src_n.id, target);
    }
    Ok(js_undef())
}

pub(super) fn ctx_graph(vm: &Vm, this: JsValue) -> EcmaResult<Rc<RefCell<AudioGraph>>> {
    let s = get_this_data::<AudioCtxData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioContext"))?;
    Ok(Rc::clone(&s.0.graph))
}

fn ctx_current_time(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = get_this_data::<AudioCtxData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioContext"))?;
    Ok(js_num(s.0.current_time.get()))
}

fn ctx_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = get_this_data::<AudioCtxData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioContext"))?
        .0
        .state
        .borrow()
        .clone();
    js_str(vm, &state)
}

fn set_ctx_state(vm: &mut Vm, this: JsValue, next: &str) -> EcmaResult<JsValue> {
    let s = get_this_data::<AudioCtxData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioContext"))?;
    *s.0.state.borrow_mut() = next.to_owned();
    make_resolved_promise(vm, js_undef())
}

fn ctx_resume(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    set_ctx_state(vm, this, "running")
}

fn ctx_suspend(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    set_ctx_state(vm, this, "suspended")
}

fn ctx_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    set_ctx_state(vm, this, "closed")
}

fn worklet_add_module(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    let s = get_this_data::<AudioCtxData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioWorklet"))?;
    s.0.worklet_modules.borrow_mut().push(url);
    make_resolved_promise(vm, js_undef())
}

fn ctx_start_rendering(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (channels, length, sample_rate, graph_rc) = {
        let s = get_this_data::<AudioCtxData>(vm, this)
            .ok_or_else(|| type_error("invalid OfflineAudioContext"))?;
        *s.0.state.borrow_mut() = "closed".to_owned();
        s.0.current_time.set(s.0.length as f64 / s.0.sample_rate);
        (
            s.0.channels,
            s.0.length,
            s.0.sample_rate,
            Rc::clone(&s.0.graph),
        )
    };
    let (nodes, edges, dest_id) = graph_rc.borrow().snapshot();
    let cfg = RenderConfig {
        channels,
        frames: length,
        sample_rate,
        dest_id,
    };
    let output = render_audio_graph(&nodes, &edges, &cfg);
    graph_rc
        .borrow()
        .write_analyser_samples(output.analyser_samples);
    let buf = make_audio_buffer_from_channels(vm, output.channels, sample_rate)?;
    make_resolved_promise(vm, JsValue::from_handle(buf))
}

pub(super) fn make_audio_param(
    vm: &mut Vm,
    default_value: f64,
) -> EcmaResult<(Handle, Rc<Cell<f64>>)> {
    let cell = Rc::new(Cell::new(default_value));
    let p = install_host_data_object(vm, vm.object_proto(), AudioParamData(Rc::clone(&cell)))?;
    define_readonly_prop(vm, p, "defaultValue", js_num(default_value))?;
    define_accessor(
        vm,
        p,
        "value",
        Some(Box::new(|vm, this, _| {
            let d = get_this_data::<AudioParamData>(vm, this)
                .ok_or_else(|| type_error("invalid AudioParam"))?;
            Ok(js_num(d.0.get()))
        })),
        Some(Box::new(|vm, this, args| {
            let val = vm.to_number(arg(args, 0));
            let d = get_this_data::<AudioParamData>(vm, this)
                .ok_or_else(|| type_error("invalid AudioParam"))?;
            d.0.set(val);
            Ok(js_num(val))
        })),
    )?;
    for name in [
        "setValueAtTime",
        "linearRampToValueAtTime",
        "exponentialRampToValueAtTime",
    ] {
        define_method(vm, p, name, Box::new(param_set_value))?;
    }
    Ok((p, cell))
}

fn param_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = vm.to_number(arg(args, 0));
    let d = get_this_data::<AudioParamData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioParam"))?;
    d.0.set(val);
    Ok(this)
}

fn ctx_create_gain(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let graph = ctx_graph(vm, this)?;
    let (gain_obj, gain_cell) = make_audio_param(vm, 1.0)?;
    let id = graph
        .borrow_mut()
        .push_node(NodeState::Gain { gain: gain_cell });
    let node = install_host_data_object(vm, vm.object_proto(), NodeHandleData { id, graph })?;
    attach_node_io(vm, node, 1, 1)?;
    define_readonly_prop(vm, node, "gain", JsValue::from_handle(gain_obj))?;
    Ok(JsValue::from_handle(node))
}

fn ctx_create_analyser(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let graph = ctx_graph(vm, this)?;
    let fft_size = Rc::new(Cell::new(2048u32));
    let samples = Rc::new(RefCell::new(Vec::new()));
    let id = graph.borrow_mut().push_node(NodeState::Analyser {
        fft_size: Rc::clone(&fft_size),
        samples: Rc::clone(&samples),
    });
    let node = install_host_data_object(
        vm,
        vm.object_proto(),
        AnalyserData {
            node: NodeHandleData { id, graph },
            fft_size,
            samples,
        },
    )?;
    attach_node_io(vm, node, 1, 1)?;
    define_accessor(
        vm,
        node,
        "fftSize",
        Some(Box::new(|vm, this, _| {
            let d = get_this_data::<AnalyserData>(vm, this)
                .ok_or_else(|| type_error("invalid AnalyserNode"))?;
            Ok(js_num(f64::from(d.fft_size.get())))
        })),
        Some(Box::new(|vm, this, args| {
            let size = vm.to_number(arg(args, 0)) as u32;
            if !size.is_power_of_two() || !(32..=32_768).contains(&size) {
                return Err(range_error(
                    "fftSize must be a power of 2 between 32 and 32768",
                ));
            }
            let d = get_this_data::<AnalyserData>(vm, this)
                .ok_or_else(|| type_error("invalid AnalyserNode"))?;
            d.fft_size.set(size);
            Ok(js_num(f64::from(size)))
        })),
    )?;
    define_accessor(
        vm,
        node,
        "frequencyBinCount",
        Some(Box::new(|vm, this, _| {
            let d = get_this_data::<AnalyserData>(vm, this)
                .ok_or_else(|| type_error("invalid AnalyserNode"))?;
            Ok(js_num(f64::from(d.fft_size.get() / 2)))
        })),
        None,
    )?;
    define_method(vm, node, "getByteFrequencyData", Box::new(fill_byte_freq))?;
    define_method(vm, node, "getByteTimeDomainData", Box::new(fill_byte_time))?;
    define_method(
        vm,
        node,
        "getFloatTimeDomainData",
        Box::new(fill_float_time),
    )?;
    define_method(vm, node, "getFloatFrequencyData", Box::new(fill_float_freq))?;
    Ok(JsValue::from_handle(node))
}

fn fill_typed_array_bytes(vm: &mut Vm, val: JsValue, fill: u8) {
    let Some(h) = val.as_handle() else { return };
    let Some(ta) = vm.heap.typed_array(h) else {
        return;
    };
    let (buffer, byte_offset, len) = (
        ta.buffer,
        ta.byte_offset,
        ta.length.saturating_mul(ta.kind.byte_width()),
    );
    if let Some(buf) = vm.heap.buffer_bytes_mut(buffer)
        && let Some(dst) = buf.get_mut(byte_offset..byte_offset + len)
    {
        dst.fill(fill);
    }
}

fn fill_byte_freq(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    fill_typed_array_bytes(vm, arg(args, 0), 0);
    Ok(js_undef())
}

fn fill_byte_time(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let samples = get_this_data::<AnalyserData>(vm, this)
        .map(|d| d.samples.borrow().clone())
        .unwrap_or_default();
    let Some(h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    let (buffer, byte_offset, length) = match vm.heap.typed_array(h) {
        Some(ta) => (ta.buffer, ta.byte_offset, ta.length),
        None => return Ok(js_undef()),
    };
    if let Some(buf) = vm.heap.buffer_bytes_mut(buffer) {
        for i in 0..length {
            let s = samples.get(i).copied().unwrap_or(0.0);
            let b = ((s * 128.0) + 128.0).clamp(0.0, 255.0).round() as u8;
            if let Some(dst) = buf.get_mut(byte_offset + i) {
                *dst = b;
            }
        }
    }
    Ok(js_undef())
}

fn fill_float_time(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let samples = get_this_data::<AnalyserData>(vm, this)
        .map(|d| d.samples.borrow().clone())
        .unwrap_or_default();
    let Some(h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    let (buffer, byte_offset, length) = match vm.heap.typed_array(h) {
        Some(ta) => (ta.buffer, ta.byte_offset, ta.length),
        None => return Ok(js_undef()),
    };
    if let Some(buf) = vm.heap.buffer_bytes_mut(buffer) {
        for i in 0..length {
            let s = samples.get(i).copied().unwrap_or(0.0);
            let off = byte_offset + i * 4;
            if let Some(dst) = buf.get_mut(off..off + 4) {
                dst.copy_from_slice(&s.to_le_bytes());
            }
        }
    }
    Ok(js_undef())
}

fn fill_float_freq(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    let (buffer, byte_offset, length) = match vm.heap.typed_array(h) {
        Some(ta) => (ta.buffer, ta.byte_offset, ta.length),
        None => return Ok(js_undef()),
    };
    if let Some(buf) = vm.heap.buffer_bytes_mut(buffer) {
        let neg_inf = f32::NEG_INFINITY.to_le_bytes();
        for i in 0..length {
            let off = byte_offset + i * 4;
            if let Some(dst) = buf.get_mut(off..off + 4) {
                dst.copy_from_slice(&neg_inf);
            }
        }
    }
    Ok(js_undef())
}

fn ctx_create_biquad(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let graph = ctx_graph(vm, this)?;
    let filter_type = Rc::new(RefCell::new("lowpass".to_owned()));
    let (freq_obj, freq_cell) = make_audio_param(vm, 350.0)?;
    let (q_obj, q_cell) = make_audio_param(vm, 1.0)?;
    let (gain_obj, _gain_cell) = make_audio_param(vm, 0.0)?;
    let id = graph.borrow_mut().push_node(NodeState::BiquadFilter {
        filter_type: Rc::clone(&filter_type),
        frequency: freq_cell,
        q: q_cell,
    });
    let node = install_host_data_object(
        vm,
        vm.object_proto(),
        BiquadData {
            node: NodeHandleData { id, graph },
            filter_type,
        },
    )?;
    attach_node_io(vm, node, 1, 1)?;
    define_accessor(
        vm,
        node,
        "type",
        Some(Box::new(|vm, this, _| {
            let t = get_this_data::<BiquadData>(vm, this)
                .ok_or_else(|| type_error("invalid BiquadFilterNode"))?
                .filter_type
                .borrow()
                .clone();
            js_str(vm, &t)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0);
            let d = get_this_data::<BiquadData>(vm, this)
                .ok_or_else(|| type_error("invalid BiquadFilterNode"))?;
            *d.filter_type.borrow_mut() = next.clone();
            js_str(vm, &next)
        })),
    )?;
    define_readonly_prop(vm, node, "frequency", JsValue::from_handle(freq_obj))?;
    define_readonly_prop(vm, node, "Q", JsValue::from_handle(q_obj))?;
    define_readonly_prop(vm, node, "gain", JsValue::from_handle(gain_obj))?;
    Ok(JsValue::from_handle(node))
}

fn ctx_create_oscillator(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let graph = ctx_graph(vm, this)?;
    let waveform = Rc::new(RefCell::new("sine".to_owned()));
    let (freq_obj, freq_cell) = make_audio_param(vm, 440.0)?;
    let (detune_obj, detune_cell) = make_audio_param(vm, 0.0)?;
    let start_time = Rc::new(Cell::new(0.0));
    let stop_time = Rc::new(Cell::new(None));
    let id = graph.borrow_mut().push_node(NodeState::Oscillator {
        waveform: Rc::clone(&waveform),
        frequency: freq_cell,
        detune: detune_cell,
        start_time: Rc::clone(&start_time),
        stop_time: Rc::clone(&stop_time),
    });
    let node = install_host_data_object(
        vm,
        vm.object_proto(),
        OscData {
            node: NodeHandleData { id, graph },
            waveform,
            start_time,
            stop_time,
        },
    )?;
    attach_node_io(vm, node, 0, 1)?;
    define_accessor(
        vm,
        node,
        "type",
        Some(Box::new(|vm, this, _| {
            let t = get_this_data::<OscData>(vm, this)
                .ok_or_else(|| type_error("invalid OscillatorNode"))?
                .waveform
                .borrow()
                .clone();
            js_str(vm, &t)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0);
            let d = get_this_data::<OscData>(vm, this)
                .ok_or_else(|| type_error("invalid OscillatorNode"))?;
            *d.waveform.borrow_mut() = next.clone();
            js_str(vm, &next)
        })),
    )?;
    define_readonly_prop(vm, node, "frequency", JsValue::from_handle(freq_obj))?;
    define_readonly_prop(vm, node, "detune", JsValue::from_handle(detune_obj))?;
    define_method(
        vm,
        node,
        "start",
        Box::new(|vm, this, args| {
            let when = arg_f64(vm, args, 0)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.0);
            if let Some(d) = get_this_data::<OscData>(vm, this) {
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
            if let Some(d) = get_this_data::<OscData>(vm, this) {
                d.stop_time.set(Some(when));
            }
            Ok(js_undef())
        }),
    )?;
    Ok(JsValue::from_handle(node))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecmar::Realm;

    fn setup() -> Realm {
        let mut realm = Realm::new().unwrap();
        let win = alloc_object(realm.vm_mut()).unwrap();
        install_webaudio_apis(realm.vm_mut(), win).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(win));
        realm
    }

    #[test]
    fn audio_context_nodes_and_offline_rendering() {
        let mut realm = setup();
        let res = realm
            .eval(
                r#"
                const ctx = new AudioContext({ sampleRate: 48000 });
                const gain = ctx.createGain();
                gain.gain.setValueAtTime(0.5, 0);
                const analyser = ctx.createAnalyser();
                analyser.fftSize = 256;
                const filter = ctx.createBiquadFilter();
                filter.frequency.value = 1000;
                gain.connect(analyser);
                analyser.connect(filter);
                filter.connect(ctx.destination);
                const td = new Uint8Array(analyser.frequencyBinCount);
                analyser.getByteTimeDomainData(td);
                let out = '';
                const off = new OfflineAudioContext(2, 512, 48000);
                off.startRendering().then(buf => {
                    out = buf.numberOfChannels + 'x' + buf.length + '@' + buf.sampleRate;
                });
                ctx.sampleRate + '|' + gain.gain.value + '|' + analyser.frequencyBinCount + '|' + td[0];
                "#,
            )
            .unwrap();
        let _ = realm.drain_microtasks();
        assert_eq!(realm.format_value(res), "48000|0.5|128|128");
        let rendered = realm.eval("out").unwrap();
        assert_eq!(realm.format_value(rendered), "2x512@48000");
    }

    #[test]
    fn offline_oscillator_gain_and_analyser_produce_real_pcm() {
        let mut realm = setup();
        realm
            .eval(
                r#"
                const off = new OfflineAudioContext(1, 480, 48000);
                const osc = off.createOscillator();
                osc.type = 'sine';
                osc.frequency.value = 1000;
                const gain = off.createGain();
                gain.gain.value = 0.5;
                const analyser = off.createAnalyser();
                analyser.fftSize = 128;
                osc.connect(gain);
                gain.connect(analyser);
                analyser.connect(off.destination);
                osc.start(0);
                let peak = 0;
                let s0 = 0;
                let s12 = 0;
                let tdFloat = new Float32Array(64);
                let tdByte = new Uint8Array(64);
                let nonZeroByte = false;
                off.startRendering().then(buf => {
                    const ch = buf.getChannelData(0);
                    s0 = ch[0];
                    s12 = ch[12];
                    for (let i = 0; i < ch.length; i++) {
                        const a = Math.abs(ch[i]);
                        if (a > peak) peak = a;
                    }
                    analyser.getFloatTimeDomainData(tdFloat);
                    analyser.getByteTimeDomainData(tdByte);
                    for (let i = 0; i < tdByte.length; i++) {
                        if (tdByte[i] !== 128) { nonZeroByte = true; break; }
                    }
                });
                "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let peak_v = realm.eval("peak").unwrap();
        let peak: f64 = realm.format_value(peak_v).parse().unwrap();
        let s0_v = realm.eval("s0").unwrap();
        let s0: f64 = realm.format_value(s0_v).parse().unwrap();
        let s12_v = realm.eval("s12").unwrap();
        let s12: f64 = realm.format_value(s12_v).parse().unwrap();
        let nzb_v = realm.eval("nonZeroByte").unwrap();
        let non_zero_byte = realm.format_value(nzb_v);
        assert!(
            (peak - 0.5).abs() < 0.02,
            "expected gain-scaled peak ~0.5, got {peak}"
        );
        assert!(s0.abs() < 1e-4, "expected sine start at ~0, got {s0}");
        // At 48kHz, 1000Hz has period 48 samples; sample 12 is quarter cycle = +0.5 after gain.
        assert!(
            (s12 - 0.5).abs() < 0.02,
            "expected quarter-cycle ~0.5, got {s12}"
        );
        assert_eq!(non_zero_byte, "true");
    }

    #[test]
    fn biquad_lowpass_attenuates_high_frequency() {
        let mut realm = setup();
        realm
            .eval(
                r#"
                function measureRms(freq, useFilter) {
                    const off = new OfflineAudioContext(1, 2048, 48000);
                    const osc = off.createOscillator();
                    osc.type = 'sine';
                    osc.frequency.value = freq;
                    if (useFilter) {
                        const flt = off.createBiquadFilter();
                        flt.type = 'lowpass';
                        flt.frequency.value = 500;
                        flt.Q.value = 0.707;
                        osc.connect(flt);
                        flt.connect(off.destination);
                    } else {
                        osc.connect(off.destination);
                    }
                    osc.start(0);
                    let rms = 0;
                    off.startRendering().then(buf => {
                        const ch = buf.getChannelData(0);
                        let sumSq = 0;
                        for (let i = 512; i < ch.length; i++) sumSq += ch[i] * ch[i];
                        rms = Math.sqrt(sumSq / (ch.length - 512));
                    });
                    return () => rms;
                }
                const getUnfiltered = measureRms(8000, false);
                const getFiltered = measureRms(8000, true);
                "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let unf_v = realm.eval("getUnfiltered()").unwrap();
        let unfiltered: f64 = realm.format_value(unf_v).parse().unwrap();
        let flt_v = realm.eval("getFiltered()").unwrap();
        let filtered: f64 = realm.format_value(flt_v).parse().unwrap();
        assert!(
            unfiltered > 0.6,
            "expected strong unfiltered signal, got {unfiltered}"
        );
        assert!(
            filtered < unfiltered * 0.1,
            "expected lowpass to attenuate 8kHz (<10%), got filtered={filtered} unfiltered={unfiltered}"
        );
    }
}
