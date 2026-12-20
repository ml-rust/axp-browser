//! Canonical IME composition trace events recorded during text input.

use serde::{Deserialize, Serialize};

use super::frame_state::FrameState;

/// Canonical IME or input trace event recorded during `InputText`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImeTraceEvent {
    /// Event type (`compositionstart`, `beforeinput`, `compositionupdate`, `input`, `compositionend`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Event payload text.
    pub data: String,
    /// Monotonic sequence number within the frame.
    pub seq: u64,
}

const MAX_IME_EVENTS: usize = 1024;

fn cap_ime_events(events: &mut Vec<ImeTraceEvent>) {
    if events.len() > MAX_IME_EVENTS {
        let excess = events.len() - MAX_IME_EVENTS;
        events.drain(..excess);
    }
}

pub(super) fn record_ime_sequence(frame: &mut FrameState, text: &str) {
    frame.ime_cancelled = false;
    let steps = [
        ("compositionstart", ""),
        ("beforeinput", text),
        ("compositionupdate", text),
        ("input", text),
        ("compositionend", text),
    ];
    for (event_type, data) in steps {
        frame.ime_seq = frame.ime_seq.saturating_add(1);
        frame.ime_events.push(ImeTraceEvent {
            event_type: event_type.to_owned(),
            data: data.to_owned(),
            seq: frame.ime_seq,
        });
    }
    cap_ime_events(&mut frame.ime_events);
}

pub(super) fn record_ime_cancel(frame: &mut FrameState) {
    frame.ime_cancelled = true;
    for event_type in ["compositionstart", "compositionend"] {
        frame.ime_seq = frame.ime_seq.saturating_add(1);
        frame.ime_events.push(ImeTraceEvent {
            event_type: event_type.to_owned(),
            data: String::new(),
            seq: frame.ime_seq,
        });
    }
    cap_ime_events(&mut frame.ime_events);
}
