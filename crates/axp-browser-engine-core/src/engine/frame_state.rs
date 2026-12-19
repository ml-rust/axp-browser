//! Per-frame document, layout, and IME trace state for [`super::CoreRenderer`].

use serde::{Deserialize, Serialize};

use crate::css::{StyleMap, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::{JsLimits, execute_document_scripts_with_partial};
use crate::layout::{LayoutTree, Viewport, compute_layout};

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

#[derive(Debug)]
pub(super) struct FrameState {
    pub(super) tab_id: u64,
    pub(super) frame_id: u64,
    pub(super) origin_id: u64,
    pub(super) document_epoch: u64,
    pub(super) url: String,
    pub(super) mutation_seq: u64,
    pub(super) cursor: u64,
    pub(super) dom: SlabDom,
    pub(super) styles: StyleMap,
    pub(super) layout: LayoutTree,
    pub(super) viewport: Viewport,
    pub(super) ime_events: Vec<ImeTraceEvent>,
    pub(super) ime_seq: u64,
    pub(super) ime_cancelled: bool,
    pub(super) last_script_error: Option<String>,
}

pub(super) fn build_document_state(
    url: &str,
    html: &str,
) -> (SlabDom, Viewport, StyleMap, LayoutTree, Option<String>) {
    let mut dom = parse_html_chunked(html);
    let mut viewport = Viewport::default();
    let (outcome, err) =
        execute_document_scripts_with_partial(&mut dom, Some(url), JsLimits::default());
    if let Some((x, y)) = outcome.scroll_to {
        viewport.scroll_x = x.max(0.0);
        viewport.scroll_y = y.max(0.0);
    }
    let last_script_error = err.map(|e| e.to_string());
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, viewport);
    (dom, viewport, styles, layout, last_script_error)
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
}
