//! Pure-Rust DSP graph renderer for Web Audio `OfflineAudioContext`.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

/// Maximum channel count supported by Web Audio buffers and contexts.
pub(crate) const MAX_AUDIO_CHANNELS: usize = 32;
/// Maximum offline render length (10 seconds at 48 kHz) to bound memory allocations.
pub(crate) const MAX_OFFLINE_FRAMES: usize = 480_000;
/// Default sample rate when omitted or invalid.
pub(crate) const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;

/// Shared immutable channel data for an `AudioBuffer`.
pub(crate) type SharedAudioChannels = Rc<Vec<Vec<f32>>>;
/// Shared mutable slot holding an optional `(channels, sample_rate)` buffer for a source node.
pub(crate) type SharedBufferSlot = Rc<RefCell<Option<(SharedAudioChannels, f64)>>>;

/// Live mutable state for a node in a Web Audio graph.
pub(crate) enum NodeState {
    Destination,
    Oscillator {
        waveform: Rc<RefCell<String>>,
        frequency: Rc<Cell<f64>>,
        detune: Rc<Cell<f64>>,
        start_time: Rc<Cell<f64>>,
        stop_time: Rc<Cell<Option<f64>>>,
    },
    BufferSource {
        buffer: SharedBufferSlot,
        playback_rate: Rc<Cell<f64>>,
        looping: Rc<Cell<bool>>,
        start_time: Rc<Cell<f64>>,
        stop_time: Rc<Cell<Option<f64>>>,
    },
    Gain {
        gain: Rc<Cell<f64>>,
    },
    BiquadFilter {
        filter_type: Rc<RefCell<String>>,
        frequency: Rc<Cell<f64>>,
        q: Rc<Cell<f64>>,
    },
    Analyser {
        fft_size: Rc<Cell<u32>>,
        samples: Rc<RefCell<Vec<f32>>>,
    },
}

impl NodeState {
    fn snapshot(&self) -> DspNode {
        match self {
            Self::Destination => DspNode::Destination,
            Self::Oscillator {
                waveform,
                frequency,
                detune,
                start_time,
                stop_time,
            } => DspNode::Oscillator {
                waveform: OscillatorWaveform::parse(&waveform.borrow()),
                frequency: frequency.get(),
                detune: detune.get(),
                start_time: start_time.get(),
                stop_time: stop_time.get(),
            },
            Self::BufferSource {
                buffer,
                playback_rate,
                looping,
                start_time,
                stop_time,
            } => {
                let (buf, sr) = match buffer.borrow().as_ref() {
                    Some((ch, sr)) => (Some((**ch).clone()), *sr),
                    None => (None, DEFAULT_SAMPLE_RATE),
                };
                DspNode::BufferSource {
                    buffer: buf,
                    source_sample_rate: sr,
                    playback_rate: playback_rate.get(),
                    looping: looping.get(),
                    start_time: start_time.get(),
                    stop_time: stop_time.get(),
                }
            }
            Self::Gain { gain } => DspNode::Gain { gain: gain.get() },
            Self::BiquadFilter {
                filter_type,
                frequency,
                q,
            } => DspNode::BiquadFilter {
                filter_type: BiquadFilterType::parse(&filter_type.borrow()),
                frequency: frequency.get(),
                q: q.get(),
            },
            Self::Analyser { .. } => DspNode::Analyser,
        }
    }
}

/// Directed Web Audio routing graph belonging to a single context.
pub(crate) struct AudioGraph {
    nodes: Vec<NodeState>,
    edges: Vec<(usize, usize)>,
    dest_id: usize,
}

impl AudioGraph {
    /// Create a graph containing only the destination node at index `0`.
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![NodeState::Destination],
            edges: Vec::new(),
            dest_id: 0,
        }
    }

    /// Append a node and return its graph index.
    pub(crate) fn push_node(&mut self, state: NodeState) -> usize {
        let id = self.nodes.len();
        self.nodes.push(state);
        id
    }

    /// Add a deduplicated edge `src -> dst`.
    pub(crate) fn connect(&mut self, src: usize, dst: usize) {
        if !self.edges.contains(&(src, dst)) {
            self.edges.push((src, dst));
        }
    }

    /// Remove outgoing edges from `src`, optionally restricted to `dst`.
    pub(crate) fn disconnect(&mut self, src: usize, dst: Option<usize>) {
        self.edges
            .retain(|&(s, d)| s != src || dst.is_some_and(|t| d != t));
    }

    /// Snapshot graph topology and parameters for offline rendering.
    pub(crate) fn snapshot(&self) -> (Vec<DspNode>, Vec<(usize, usize)>, usize) {
        (
            self.nodes.iter().map(NodeState::snapshot).collect(),
            self.edges.clone(),
            self.dest_id,
        )
    }

    /// Store rendered mono samples into each visited `AnalyserNode`.
    pub(crate) fn write_analyser_samples(&self, captured: Vec<(usize, Vec<f32>)>) {
        for (node_id, mono) in captured {
            if let Some(NodeState::Analyser { fft_size, samples }) = self.nodes.get(node_id) {
                let start = mono.len().saturating_sub(fft_size.get() as usize);
                *samples.borrow_mut() = mono.get(start..).unwrap_or(&[]).to_vec();
            }
        }
    }
}

/// Supported oscillator waveforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OscillatorWaveform {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

impl OscillatorWaveform {
    /// Parse a JS `OscillatorType` string, defaulting to `Sine`.
    #[must_use]
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "square" => Self::Square,
            "sawtooth" => Self::Sawtooth,
            "triangle" => Self::Triangle,
            _ => Self::Sine,
        }
    }

    #[inline]
    fn sample(self, phase: f64) -> f64 {
        match self {
            Self::Sine => (2.0 * PI * phase).sin(),
            Self::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Self::Sawtooth => 2.0 * phase - 1.0,
            Self::Triangle => {
                if phase < 0.5 {
                    4.0 * phase - 1.0
                } else {
                    3.0 - 4.0 * phase
                }
            }
        }
    }
}

/// Supported RBJ 2nd-order biquad filter modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BiquadFilterType {
    Lowpass,
    Highpass,
    Bandpass,
}

impl BiquadFilterType {
    /// Parse a JS `BiquadFilterType` string, defaulting to `Lowpass`.
    #[must_use]
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "highpass" => Self::Highpass,
            "bandpass" => Self::Bandpass,
            _ => Self::Lowpass,
        }
    }
}

/// Snapshot of a single node in the offline DSP render graph.
#[derive(Debug, Clone)]
pub(crate) enum DspNode {
    Destination,
    Oscillator {
        waveform: OscillatorWaveform,
        frequency: f64,
        detune: f64,
        start_time: f64,
        stop_time: Option<f64>,
    },
    BufferSource {
        buffer: Option<Vec<Vec<f32>>>,
        source_sample_rate: f64,
        playback_rate: f64,
        looping: bool,
        start_time: f64,
        stop_time: Option<f64>,
    },
    Gain {
        gain: f64,
    },
    BiquadFilter {
        filter_type: BiquadFilterType,
        frequency: f64,
        q: f64,
    },
    Analyser,
}

/// Render parameters for [`render_audio_graph`].
pub(crate) struct RenderConfig {
    pub(crate) channels: usize,
    pub(crate) frames: usize,
    pub(crate) sample_rate: f64,
    pub(crate) dest_id: usize,
}

/// Output of [`render_audio_graph`], including captured mono time-domain samples for analysers.
pub(crate) struct RenderOutput {
    pub(crate) channels: Vec<Vec<f32>>,
    pub(crate) analyser_samples: Vec<(usize, Vec<f32>)>,
}

/// Render a Web Audio node graph into multi-channel `f32` PCM buffers.
#[must_use]
pub(crate) fn render_audio_graph(
    nodes: &[DspNode],
    edges: &[(usize, usize)],
    config: &RenderConfig,
) -> RenderOutput {
    let ch = config.channels.clamp(1, MAX_AUDIO_CHANNELS);
    let len = config.frames.clamp(1, MAX_OFFLINE_FRAMES);
    let sr = if config.sample_rate.is_finite() && config.sample_rate > 0.0 {
        config.sample_rate
    } else {
        DEFAULT_SAMPLE_RATE
    };
    let mut ctx = RenderCtx {
        nodes,
        edges,
        channels: ch,
        frames: len,
        sample_rate: sr,
        cache: vec![None; nodes.len()],
        visiting: vec![false; nodes.len()],
        analyser_samples: Vec::new(),
    };
    let out = if config.dest_id < nodes.len() {
        ctx.eval_node(config.dest_id)
    } else {
        vec![vec![0.0f32; len]; ch]
    };
    RenderOutput {
        channels: out,
        analyser_samples: ctx.analyser_samples,
    }
}

struct RenderCtx<'a> {
    nodes: &'a [DspNode],
    edges: &'a [(usize, usize)],
    channels: usize,
    frames: usize,
    sample_rate: f64,
    cache: Vec<Option<Vec<Vec<f32>>>>,
    visiting: Vec<bool>,
    analyser_samples: Vec<(usize, Vec<f32>)>,
}

impl RenderCtx<'_> {
    fn silence(&self) -> Vec<Vec<f32>> {
        vec![vec![0.0f32; self.frames]; self.channels]
    }

    fn sum_inputs(&mut self, node_id: usize) -> Vec<Vec<f32>> {
        let upstream: Vec<usize> = self
            .edges
            .iter()
            .filter_map(|&(src, dst)| (dst == node_id).then_some(src))
            .collect();
        let mut sum = self.silence();
        for src in upstream {
            let input = self.eval_node(src);
            for (dst_ch, src_ch) in sum.iter_mut().zip(input.iter()) {
                for (d, &s) in dst_ch.iter_mut().zip(src_ch.iter()) {
                    *d += s;
                }
            }
        }
        sum
    }

    fn eval_node(&mut self, node_id: usize) -> Vec<Vec<f32>> {
        let Some(node) = self.nodes.get(node_id) else {
            return self.silence();
        };
        if let Some(cached) = self.cache.get(node_id).and_then(|c| c.clone()) {
            return cached;
        }
        if self.visiting.get(node_id).copied().unwrap_or(true) {
            return self.silence();
        }
        if let Some(slot) = self.visiting.get_mut(node_id) {
            *slot = true;
        }
        let buf = match node {
            DspNode::Destination => self.sum_inputs(node_id),
            DspNode::Oscillator {
                waveform,
                frequency,
                detune,
                start_time,
                stop_time,
            } => self.render_oscillator(*waveform, *frequency, *detune, *start_time, *stop_time),
            DspNode::BufferSource {
                buffer,
                source_sample_rate,
                playback_rate,
                looping,
                start_time,
                stop_time,
            } => self.render_buffer_source(
                buffer.as_deref(),
                *source_sample_rate,
                *playback_rate,
                *looping,
                *start_time,
                *stop_time,
            ),
            DspNode::Gain { gain } => {
                let mut sum = self.sum_inputs(node_id);
                let g = if gain.is_finite() { *gain as f32 } else { 0.0 };
                for ch in &mut sum {
                    for sample in ch {
                        *sample *= g;
                    }
                }
                sum
            }
            DspNode::BiquadFilter {
                filter_type,
                frequency,
                q,
            } => {
                let mut sum = self.sum_inputs(node_id);
                apply_biquad(&mut sum, self.sample_rate, *filter_type, *frequency, *q);
                sum
            }
            DspNode::Analyser => {
                let sum = self.sum_inputs(node_id);
                let mono = mix_to_mono(&sum, self.frames);
                self.analyser_samples.push((node_id, mono));
                sum
            }
        };
        if let Some(slot) = self.visiting.get_mut(node_id) {
            *slot = false;
        }
        if let Some(slot) = self.cache.get_mut(node_id) {
            *slot = Some(buf.clone());
        }
        buf
    }

    fn render_oscillator(
        &self,
        waveform: OscillatorWaveform,
        frequency: f64,
        detune: f64,
        start_time: f64,
        stop_time: Option<f64>,
    ) -> Vec<Vec<f32>> {
        let mut mono = vec![0.0f32; self.frames];
        let base_freq = if frequency.is_finite() {
            frequency
        } else {
            440.0
        };
        let detune_cents = if detune.is_finite() { detune } else { 0.0 };
        let eff_freq = (base_freq * (detune_cents / 1200.0).exp2()).clamp(0.0, self.sample_rate);
        let phase_inc = eff_freq / self.sample_rate;
        let mut phase = 0.0f64;
        for (i, out) in mono.iter_mut().enumerate() {
            let t = i as f64 / self.sample_rate;
            if t < start_time {
                continue;
            }
            if let Some(stop) = stop_time
                && t >= stop
            {
                break;
            }
            *out = waveform.sample(phase) as f32;
            phase = (phase + phase_inc).rem_euclid(1.0);
        }
        vec![mono; self.channels]
    }

    fn render_buffer_source(
        &self,
        buffer: Option<&[Vec<f32>]>,
        source_sample_rate: f64,
        playback_rate: f64,
        looping: bool,
        start_time: f64,
        stop_time: Option<f64>,
    ) -> Vec<Vec<f32>> {
        let Some(src) = buffer else {
            return self.silence();
        };
        let src_len = src.first().map_or(0, Vec::len);
        if src.is_empty() || src_len == 0 {
            return self.silence();
        }
        let src_sr = if source_sample_rate.is_finite() && source_sample_rate > 0.0 {
            source_sample_rate
        } else {
            self.sample_rate
        };
        let rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };
        let mut out = self.silence();
        for frame in 0..self.frames {
            let t = frame as f64 / self.sample_rate;
            if t < start_time {
                continue;
            }
            if let Some(stop) = stop_time
                && t >= stop
            {
                break;
            }
            let raw_pos = (t - start_time) * rate * src_sr;
            let pos = if looping {
                raw_pos.rem_euclid(src_len as f64)
            } else if raw_pos >= src_len as f64 {
                break;
            } else {
                raw_pos
            };
            let idx0 = pos.floor() as usize;
            let frac = (pos - idx0 as f64) as f32;
            let idx1 = if looping {
                (idx0 + 1) % src_len
            } else {
                idx0 + 1
            };
            for (ch, dst_ch) in out.iter_mut().enumerate() {
                let src_ch = &src[ch.min(src.len() - 1)];
                let s0 = src_ch.get(idx0).copied().unwrap_or(0.0);
                let s1 = src_ch.get(idx1).copied().unwrap_or(0.0);
                if let Some(dst) = dst_ch.get_mut(frame) {
                    *dst = s0 + (s1 - s0) * frac;
                }
            }
        }
        out
    }
}

fn mix_to_mono(channels: &[Vec<f32>], frames: usize) -> Vec<f32> {
    if channels.is_empty() {
        return vec![0.0; frames];
    }
    let inv = 1.0 / channels.len() as f32;
    let mut mono = vec![0.0f32; frames];
    for ch in channels {
        for (dst, &s) in mono.iter_mut().zip(ch.iter()) {
            *dst += s * inv;
        }
    }
    mono
}

/// Apply a standard 2nd-order RBJ biquad filter in-place to each channel.
fn apply_biquad(
    channels: &mut [Vec<f32>],
    sample_rate: f64,
    filter_type: BiquadFilterType,
    frequency: f64,
    q: f64,
) {
    let nyquist = sample_rate * 0.499;
    let fc = if frequency.is_finite() {
        frequency.clamp(10.0, nyquist.max(10.0))
    } else {
        350.0_f64.min(nyquist.max(10.0))
    };
    let q_val = if q.is_finite() { q.max(0.0001) } else { 1.0 };
    let w0 = 2.0 * PI * fc / sample_rate;
    let cos_w = w0.cos();
    let sin_w = w0.sin();
    let alpha = sin_w / (2.0 * q_val);

    let (b0, b1, b2, a0, a1, a2) = match filter_type {
        BiquadFilterType::Lowpass => (
            (1.0 - cos_w) * 0.5,
            1.0 - cos_w,
            (1.0 - cos_w) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w,
            1.0 - alpha,
        ),
        BiquadFilterType::Highpass => (
            (1.0 + cos_w) * 0.5,
            -(1.0 + cos_w),
            (1.0 + cos_w) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w,
            1.0 - alpha,
        ),
        BiquadFilterType::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w, 1.0 - alpha),
    };
    let nb0 = b0 / a0;
    let nb1 = b1 / a0;
    let nb2 = b2 / a0;
    let na1 = a1 / a0;
    let na2 = a2 / a0;

    for ch in channels {
        let mut x1 = 0.0f64;
        let mut x2 = 0.0f64;
        let mut y1 = 0.0f64;
        let mut y2 = 0.0f64;
        for sample in ch.iter_mut() {
            let x0 = f64::from(*sample);
            let y0 = nb0 * x0 + nb1 * x1 + nb2 * x2 - na1 * y1 - na2 * y2;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y0;
            *sample = y0 as f32;
        }
    }
}
