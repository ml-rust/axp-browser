//! HTTP byte-range helpers, `TimeRanges` JS wrapper, range ingestion, and playback progression.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg_f64, define_accessor, define_method, dom_exception, get_this_data, get_vm_data_mut,
    install_host_data_object, js_num, type_error,
};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::media_api::{MediaStore, ensure_media_state};
use crate::js::media_probe::probe_media_metadata;

pub(crate) const INITIAL_RANGE_BYTES: u64 = 65_536;
pub(crate) const BYTES_PER_SECOND_ESTIMATE: f64 = 65_536.0;
const MAX_BUFFERED_RANGES: usize = 64;
const MAX_RANGE_CHUNK_BYTES: usize = 16 * 1024 * 1024;
const NETWORK_IDLE: u32 = 1;
const HAVE_NOTHING: u32 = 0;
const HAVE_METADATA: u32 = 1;
const HAVE_CURRENT_DATA: u32 = 2;
const HAVE_FUTURE_DATA: u32 = 3;
const HAVE_ENOUGH_DATA: u32 = 4;
const FUTURE_DATA_MIN_SECS: f64 = 0.25;
const ENOUGH_DATA_MIN_SECS: f64 = 1.0;

/// Return `true` if `url` uses `http://` or `https://` (never `blob:` or `data:`).
#[must_use]
pub(crate) fn is_http_media_url(url: &str) -> bool {
    (url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://"))
        || (url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://"))
}

/// Estimate an HTTP `206` byte range `(start, end)` for seeking to `target_secs`.
#[must_use]
pub(crate) fn estimate_seek_range(
    total_bytes: Option<u64>,
    duration: f64,
    target_secs: f64,
) -> (u64, u64) {
    let raw_start = if let Some(total) = total_bytes
        && total > 0
        && duration.is_finite()
        && duration > 0.0
    {
        let ratio = (target_secs / duration).clamp(0.0, 1.0);
        (ratio * total as f64).floor() as u64
    } else {
        (target_secs.max(0.0) * BYTES_PER_SECOND_ESTIMATE).round() as u64
    };
    let start = match total_bytes {
        Some(total) if total > 0 => raw_start.min(total - 1),
        _ => raw_start,
    };
    let end = start.saturating_add(INITIAL_RANGE_BYTES - 1);
    let clamped_end = match total_bytes {
        Some(total) if total > 0 => end.min(total - 1),
        _ => end,
    };
    (start, clamped_end)
}

/// Merge a half-open byte interval `[start, end)` into a sorted, bounded range list.
pub(crate) fn merge_byte_range(ranges: &mut Vec<(u64, u64)>, start: u64, end: u64) {
    if end <= start {
        return;
    }
    ranges.push((start, end));
    ranges.sort_by_key(|r| (r.0, r.1));
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges.drain(..) {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    if merged.len() > MAX_BUFFERED_RANGES {
        merged.truncate(MAX_BUFFERED_RANGES);
    }
    *ranges = merged;
}

/// Convert half-open byte intervals into estimated time intervals in seconds.
#[must_use]
pub(crate) fn byte_ranges_to_time_ranges(
    byte_ranges: &[(u64, u64)],
    total_bytes: Option<u64>,
    duration: f64,
) -> Vec<(f64, f64)> {
    byte_ranges
        .iter()
        .map(|&(s, e)| {
            if let Some(total) = total_bytes
                && total > 0
                && duration.is_finite()
                && duration > 0.0
            {
                let start_s = (s as f64 / total as f64) * duration;
                let end_s = (e as f64 / total as f64) * duration;
                (start_s, end_s.max(start_s))
            } else {
                let start_s = s as f64 / BYTES_PER_SECOND_ESTIMATE;
                let end_s = e as f64 / BYTES_PER_SECOND_ESTIMATE;
                (start_s, end_s.max(start_s))
            }
        })
        .collect()
}

#[derive(Clone)]
struct TimeRangesData {
    ranges: Vec<(f64, f64)>,
}

impl HostData for TimeRangesData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Build a JS `TimeRanges` object exposing `length`, `start(index)`, and `end(index)`.
pub(crate) fn build_time_ranges_object(ranges: Vec<(f64, f64)>, vm: &mut Vm) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), TimeRangesData { ranges })?;
    define_accessor(vm, obj, "length", Some(Box::new(tr_get_length)), None)?;
    define_method(vm, obj, "start", Box::new(tr_start))?;
    define_method(vm, obj, "end", Box::new(tr_end))?;
    Ok(obj)
}

fn tr_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<TimeRangesData>(vm, this)
        .ok_or_else(|| type_error("invalid TimeRanges receiver"))?;
    Ok(js_num(data.ranges.len() as f64))
}

fn tr_bound(vm: &mut Vm, this: JsValue, args: &[JsValue], end: bool) -> EcmaResult<JsValue> {
    let idx = arg_f64(vm, args, 0).unwrap_or(0.0).max(0.0) as usize;
    let range = get_this_data::<TimeRangesData>(vm, this)
        .ok_or_else(|| type_error("invalid TimeRanges receiver"))?
        .ranges
        .get(idx)
        .copied();
    let Some((s, e)) = range else {
        return Err(dom_exception(
            "IndexSizeError",
            "TimeRanges index out of bounds",
        ));
    };
    Ok(js_num(if end { e } else { s }))
}

fn tr_start(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    tr_bound(vm, this, args, false)
}

fn tr_end(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    tr_bound(vm, this, args, true)
}

/// Apply an HTTP `206` byte-range chunk response to an `HTMLMediaElement`, updating
/// buffered ranges, advancing `readyState`, and dispatching media lifecycle events.
#[allow(dead_code)]
pub(crate) fn ingest_media_range_response(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    start_byte: u64,
    total_bytes: Option<u64>,
    chunk: &[u8],
) -> EcmaResult<()> {
    if chunk.len() > MAX_RANGE_CHUNK_BYTES {
        return Err(dom_exception(
            "QuotaExceededError",
            "media range chunk exceeds maximum size (16 MiB)",
        ));
    }
    let Some(generation) = with_doc_dom(vm, doc_id, |state| {
        state.dom.get(slot).map(|node| node.generation)
    })?
    else {
        return Ok(());
    };
    let handle = ElementHandle {
        doc_id,
        slot,
        generation,
    };
    let mut fire_loadedmetadata = false;
    let mut fire_canplay = false;
    let mut fire_canplaythrough = false;
    let has_bytes = !chunk.is_empty();
    let probed = if start_byte == 0 && has_bytes {
        probe_media_metadata(chunk)
    } else {
        None
    };

    ensure_media_state(&handle, vm, |st| {
        let prev_ready = st.ready_state;
        let had_metadata = st.metadata_loaded;
        if let Some(total) = total_bytes {
            st.total_bytes = Some(total);
        }
        if let Some(meta) = &probed {
            if let Some(d) = meta.duration_secs
                && d.is_finite()
                && d > 0.0
            {
                st.duration = d;
            }
            if let Some(w) = meta.width {
                st.video_width = w;
            }
            if let Some(h) = meta.height {
                st.video_height = h;
            }
        }
        if has_bytes {
            let end_byte = start_byte.saturating_add(chunk.len() as u64);
            merge_byte_range(&mut st.buffered_bytes, start_byte, end_byte);
        }
        let max_byte_end = st.buffered_bytes.iter().map(|&(_, e)| e).max().unwrap_or(0);
        if !st.duration.is_finite()
            && let Some(total) = st.total_bytes
            && total > 0
        {
            st.duration = (total as f64 / BYTES_PER_SECOND_ESTIMATE)
                .max(max_byte_end as f64 / BYTES_PER_SECOND_ESTIMATE);
        }
        st.buffered = byte_ranges_to_time_ranges(&st.buffered_bytes, st.total_bytes, st.duration);
        let max_secs = st.buffered.iter().map(|&(_, e)| e).fold(0.0_f64, f64::max);
        let covers_all = st.total_bytes.is_some_and(|total| {
            total > 0 && st.buffered_bytes.iter().any(|&(s, e)| s == 0 && e >= total)
        });
        let computed_ready = if covers_all || max_secs >= ENOUGH_DATA_MIN_SECS {
            HAVE_ENOUGH_DATA
        } else if max_secs >= FUTURE_DATA_MIN_SECS {
            HAVE_FUTURE_DATA
        } else if has_bytes || max_secs > 0.0 {
            HAVE_CURRENT_DATA
        } else if st.total_bytes.is_some() || probed.is_some() {
            HAVE_METADATA
        } else {
            HAVE_NOTHING
        };
        st.ready_state = st.ready_state.max(computed_ready);
        st.network_state = NETWORK_IDLE;
        if !had_metadata && st.ready_state >= HAVE_METADATA {
            st.metadata_loaded = true;
            fire_loadedmetadata = true;
        }
        if prev_ready < HAVE_FUTURE_DATA && st.ready_state >= HAVE_FUTURE_DATA {
            fire_canplay = true;
        }
        if prev_ready < HAVE_ENOUGH_DATA && st.ready_state >= HAVE_ENOUGH_DATA {
            fire_canplaythrough = true;
        }
    })?;

    if fire_loadedmetadata {
        let _ = dispatch_event_on_handle(handle.clone(), "loadedmetadata", vm)?;
    }
    if fire_canplay {
        let _ = dispatch_event_on_handle(handle.clone(), "canplay", vm)?;
    }
    if fire_canplaythrough {
        let _ = dispatch_event_on_handle(handle.clone(), "canplaythrough", vm)?;
    }
    if has_bytes {
        let _ = dispatch_event_on_handle(handle, "timeupdate", vm)?;
    }
    Ok(())
}

/// Advance all playing `HTMLMediaElement` instances by `delta_secs`, clamping `currentTime`
/// to `[0, duration]` and dispatching `timeupdate` / `ended` events.
#[allow(dead_code)]
pub(crate) fn advance_media_playback(vm: &mut Vm, delta_secs: f64) -> EcmaResult<()> {
    if !delta_secs.is_finite() || delta_secs <= 0.0 {
        return Ok(());
    }
    let mut events: Vec<(ElementHandle, bool)> = Vec::new();
    if let Some(store) = get_vm_data_mut::<MediaStore>(vm) {
        let urls = &store.object_urls;
        for (&slot, st) in &mut store.elements {
            if st.paused || st.ended || st.generation == 0 {
                continue;
            }
            let ms_dur = urls
                .get(&st.src)
                .and_then(|rc| rc.try_borrow().ok())
                .map(|ms| ms.duration)
                .filter(|d| d.is_finite() && *d > 0.0);
            let dur = ms_dur.unwrap_or(st.duration);
            let next = (st.current_time + delta_secs * st.playback_rate).max(0.0);
            let reached_end = if dur.is_finite() && dur >= 0.0 {
                st.current_time = next.min(dur);
                st.current_time >= dur
            } else {
                st.current_time = next;
                false
            };
            if reached_end {
                st.ended = true;
                st.paused = true;
            }
            events.push((
                ElementHandle {
                    doc_id: st.doc_id,
                    slot,
                    generation: st.generation,
                },
                reached_end,
            ));
        }
    }
    for (handle, reached_end) in events {
        let _ = dispatch_event_on_handle(handle.clone(), "timeupdate", vm)?;
        if reached_end {
            let _ = dispatch_event_on_handle(handle, "ended", vm)?;
        }
    }
    Ok(())
}
