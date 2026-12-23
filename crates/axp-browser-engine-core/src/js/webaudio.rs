//! Web Audio API (`AudioContext`, `OfflineAudioContext`, `GainNode`, `AnalyserNode`,
//! `BiquadFilterNode`, `OscillatorNode`, `AudioBuffer`, `AudioBufferSourceNode`,
//! `AudioWorkletNode`) for `ecmar`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, get_prop, get_this_data, install_host_data_object, js_bool, js_null,
    js_num, js_str, js_undef, make_resolved_promise, range_error, set_prop, type_error,
};

const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;
const MAX_AUDIO_CHANNELS: usize = 32;
const MAX_BUFFER_FRAMES: usize = 1_048_576;

struct AudioCtxState {
    sample_rate: f64,
    current_time: Cell<f64>,
    state: RefCell<String>,
    channels: usize,
    length: usize,
    worklet_modules: RefCell<Vec<String>>,
}

#[derive(Clone)]
struct AudioCtxData(Rc<AudioCtxState>);

impl HostData for AudioCtxData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct AudioParamData {
    value: Cell<f64>,
}

impl HostData for AudioParamData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct AudioBufferData {
    channels: Vec<Vec<f32>>,
}

impl HostData for AudioBufferData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct AnalyserData {
    fft_size: Cell<u32>,
}

impl HostData for AnalyserData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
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
        let (h, _proto) = vm.create_constructor(ctor)?;
        let val = JsValue::from_handle(h);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn audio_context_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let sample_rate = arg(args, 0)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "sampleRate").ok())
        .map(|v| vm.to_number(v))
        .filter(|sr| sr.is_finite() && *sr > 0.0)
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let state = Rc::new(AudioCtxState {
        sample_rate,
        current_time: Cell::new(0.0),
        state: RefCell::new("running".to_owned()),
        channels: 2,
        length: 0,
        worklet_modules: RefCell::new(Vec::new()),
    });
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
                .map(|v| vm.to_number(v).clamp(1.0, MAX_BUFFER_FRAMES as f64) as usize)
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
            .clamp(1.0, MAX_BUFFER_FRAMES as f64) as usize;
        let sr = arg_f64(vm, args, 2)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(DEFAULT_SAMPLE_RATE);
        (ch, len, sr)
    };
    let state = Rc::new(AudioCtxState {
        sample_rate,
        current_time: Cell::new(0.0),
        state: RefCell::new("suspended".to_owned()),
        channels,
        length,
        worklet_modules: RefCell::new(Vec::new()),
    });
    Ok(JsValue::from_handle(build_audio_ctx_obj(vm, state, true)?))
}

fn build_audio_ctx_obj(
    vm: &mut Vm,
    state: Rc<AudioCtxState>,
    is_offline: bool,
) -> EcmaResult<Handle> {
    let dest = make_base_node(vm, 1, 0)?;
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
    define_method(vm, obj, "createGain", Box::new(ctx_create_gain))?;
    define_method(vm, obj, "createAnalyser", Box::new(ctx_create_analyser))?;
    define_method(vm, obj, "createBiquadFilter", Box::new(ctx_create_biquad))?;
    define_method(vm, obj, "createOscillator", Box::new(ctx_create_oscillator))?;
    define_method(vm, obj, "createBuffer", Box::new(ctx_create_buffer))?;
    define_method(
        vm,
        obj,
        "createBufferSource",
        Box::new(ctx_create_buffer_source),
    )?;
    define_method(vm, obj, "resume", Box::new(ctx_resume))?;
    define_method(vm, obj, "suspend", Box::new(ctx_suspend))?;
    define_method(vm, obj, "close", Box::new(ctx_close))?;
    if is_offline {
        define_readonly_prop(vm, obj, "length", js_num(length as f64))?;
        define_method(vm, obj, "startRendering", Box::new(ctx_start_rendering))?;
    }
    Ok(obj)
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
    let (channels, length, sample_rate) = {
        let s = get_this_data::<AudioCtxData>(vm, this)
            .ok_or_else(|| type_error("invalid OfflineAudioContext"))?;
        *s.0.state.borrow_mut() = "closed".to_owned();
        (s.0.channels, s.0.length, s.0.sample_rate)
    };
    let buf = make_audio_buffer(vm, channels, length, sample_rate)?;
    make_resolved_promise(vm, JsValue::from_handle(buf))
}

fn make_audio_param(vm: &mut Vm, default_value: f64) -> EcmaResult<Handle> {
    let p = install_host_data_object(
        vm,
        vm.object_proto(),
        AudioParamData {
            value: Cell::new(default_value),
        },
    )?;
    define_readonly_prop(vm, p, "defaultValue", js_num(default_value))?;
    define_accessor(
        vm,
        p,
        "value",
        Some(Box::new(|vm, this, _| {
            let d = get_this_data::<AudioParamData>(vm, this)
                .ok_or_else(|| type_error("invalid AudioParam"))?;
            Ok(js_num(d.value.get()))
        })),
        Some(Box::new(|vm, this, args| {
            let val = vm.to_number(arg(args, 0));
            let d = get_this_data::<AudioParamData>(vm, this)
                .ok_or_else(|| type_error("invalid AudioParam"))?;
            d.value.set(val);
            Ok(js_num(val))
        })),
    )?;
    define_method(vm, p, "setValueAtTime", Box::new(param_set_value))?;
    define_method(vm, p, "linearRampToValueAtTime", Box::new(param_set_value))?;
    define_method(
        vm,
        p,
        "exponentialRampToValueAtTime",
        Box::new(param_set_value),
    )?;
    Ok(p)
}

fn param_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = vm.to_number(arg(args, 0));
    let d = get_this_data::<AudioParamData>(vm, this)
        .ok_or_else(|| type_error("invalid AudioParam"))?;
    d.value.set(val);
    Ok(this)
}

fn make_base_node(vm: &mut Vm, inputs: u32, outputs: u32) -> EcmaResult<Handle> {
    let node = alloc_object(vm)?;
    define_readonly_prop(vm, node, "numberOfInputs", js_num(f64::from(inputs)))?;
    define_readonly_prop(vm, node, "numberOfOutputs", js_num(f64::from(outputs)))?;
    define_method(vm, node, "connect", Box::new(|_, _, args| Ok(arg(args, 0))))?;
    define_method(vm, node, "disconnect", Box::new(|_, _, _| Ok(js_undef())))?;
    Ok(node)
}

fn ctx_create_gain(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = make_base_node(vm, 1, 1)?;
    let gain = make_audio_param(vm, 1.0)?;
    define_readonly_prop(vm, node, "gain", JsValue::from_handle(gain))?;
    Ok(JsValue::from_handle(node))
}

fn ctx_create_analyser(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = install_host_data_object(
        vm,
        vm.object_proto(),
        AnalyserData {
            fft_size: Cell::new(2048),
        },
    )?;
    define_readonly_prop(vm, node, "numberOfInputs", js_num(1.0))?;
    define_readonly_prop(vm, node, "numberOfOutputs", js_num(1.0))?;
    define_method(vm, node, "connect", Box::new(|_, _, args| Ok(arg(args, 0))))?;
    define_method(vm, node, "disconnect", Box::new(|_, _, _| Ok(js_undef())))?;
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
    define_method(vm, node, "getFloatFrequencyData", Box::new(fill_float_freq))?;
    Ok(JsValue::from_handle(node))
}

fn fill_typed_array_bytes(vm: &mut Vm, val: JsValue, fill: u8) {
    let Some(h) = val.as_handle() else { return };
    let (buffer, byte_offset, len) = match vm.heap.get(h) {
        Some(HeapObject::TypedArray(ta)) => (
            ta.buffer,
            ta.byte_offset,
            ta.length.saturating_mul(ta.kind.byte_width()),
        ),
        _ => return,
    };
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

fn fill_byte_time(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    fill_typed_array_bytes(vm, arg(args, 0), 128);
    Ok(js_undef())
}

fn fill_float_freq(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    let (buffer, byte_offset, length) = match vm.heap.get(h) {
        Some(HeapObject::TypedArray(ta)) => (ta.buffer, ta.byte_offset, ta.length),
        _ => return Ok(js_undef()),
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

fn ctx_create_biquad(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = make_base_node(vm, 1, 1)?;
    let kind = js_str(vm, "lowpass")?;
    let freq = make_audio_param(vm, 350.0)?;
    let q = make_audio_param(vm, 1.0)?;
    let gain = make_audio_param(vm, 0.0)?;
    set_prop(vm, node, "type", kind)?;
    define_readonly_prop(vm, node, "frequency", JsValue::from_handle(freq))?;
    define_readonly_prop(vm, node, "Q", JsValue::from_handle(q))?;
    define_readonly_prop(vm, node, "gain", JsValue::from_handle(gain))?;
    Ok(JsValue::from_handle(node))
}

fn ctx_create_oscillator(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = make_base_node(vm, 0, 1)?;
    let kind = js_str(vm, "sine")?;
    let freq = make_audio_param(vm, 440.0)?;
    let detune = make_audio_param(vm, 0.0)?;
    set_prop(vm, node, "type", kind)?;
    define_readonly_prop(vm, node, "frequency", JsValue::from_handle(freq))?;
    define_readonly_prop(vm, node, "detune", JsValue::from_handle(detune))?;
    define_method(vm, node, "start", Box::new(|_, _, _| Ok(js_undef())))?;
    define_method(vm, node, "stop", Box::new(|_, _, _| Ok(js_undef())))?;
    Ok(JsValue::from_handle(node))
}

fn make_audio_buffer(
    vm: &mut Vm,
    num_channels: usize,
    length: usize,
    sample_rate: f64,
) -> EcmaResult<Handle> {
    let ch = num_channels.clamp(1, MAX_AUDIO_CHANNELS);
    let len = length.clamp(1, MAX_BUFFER_FRAMES);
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
            channels: vec![vec![0.0f32; len]; ch],
        },
    )?;
    define_readonly_prop(vm, buf, "numberOfChannels", js_num(ch as f64))?;
    define_readonly_prop(vm, buf, "length", js_num(len as f64))?;
    define_readonly_prop(vm, buf, "sampleRate", js_num(sr))?;
    define_readonly_prop(vm, buf, "duration", js_num(duration))?;
    define_method(vm, buf, "getChannelData", Box::new(buffer_get_channel_data))?;
    Ok(buf)
}

fn ctx_create_buffer(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ch = arg_f64(vm, args, 0).unwrap_or(1.0) as usize;
    let len = arg_f64(vm, args, 1).unwrap_or(1.0) as usize;
    let sr = arg_f64(vm, args, 2).unwrap_or(DEFAULT_SAMPLE_RATE);
    Ok(JsValue::from_handle(make_audio_buffer(vm, ch, len, sr)?))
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

fn ctx_create_buffer_source(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = make_base_node(vm, 0, 1)?;
    let rate = make_audio_param(vm, 1.0)?;
    set_prop(vm, node, "buffer", js_null())?;
    set_prop(vm, node, "loop", js_bool(false))?;
    define_readonly_prop(vm, node, "playbackRate", JsValue::from_handle(rate))?;
    define_method(vm, node, "start", Box::new(|_, _, _| Ok(js_undef())))?;
    define_method(vm, node, "stop", Box::new(|_, _, _| Ok(js_undef())))?;
    Ok(JsValue::from_handle(node))
}

fn audio_worklet_node_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = make_base_node(vm, 1, 1)?;
    let port = alloc_object(vm)?;
    define_method(vm, port, "postMessage", Box::new(|_, _, _| Ok(js_undef())))?;
    let params = alloc_array(vm, Vec::new())?;
    define_readonly_prop(vm, node, "port", JsValue::from_handle(port))?;
    define_readonly_prop(vm, node, "parameters", JsValue::from_handle(params))?;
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
}
