//! Media Source Extensions (`MediaSource`, `SourceBuffer`, `TimeRanges`) and object URLs.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

pub(crate) use crate::js::blob::install_blob_api;
use crate::js::blob::{register_blob_url, revoke_blob_url};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_accessor, define_method,
    dom_exception, get_prop, get_this_data, get_vm_data_mut, install_host_data_object, js_bool,
    js_num, js_str, js_undef, set_prop, type_error,
};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::media_api::{MediaStore, can_play_mime};
use crate::js::media_probe::{MediaMetadata, probe_media_metadata};
use crate::js::media_ranges::{BYTES_PER_SECOND_ESTIMATE, build_time_ranges_object};

/// Aggregate byte quota for all `SourceBuffer` appends within one `MediaSource` (`16 MiB`).
const MAX_MSE_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_MSE_PENDING_CHUNKS: usize = 256;
const MAX_SOURCE_BUFFERS: usize = 16;
const MAX_SB_LISTENERS: usize = 32;
const MAX_SB_EVENT_TYPE_BYTES: usize = 64;
const MAX_SB_EVENT_DEPTH: u32 = 8;
const MAX_OBJECT_URLS: usize = 2_048;
const HAVE_METADATA: u32 = 1;
const HAVE_CURRENT_DATA: u32 = 2;
const HAVE_FUTURE_DATA: u32 = 3;
const HAVE_ENOUGH_DATA: u32 = 4;

/// Raw chunk appended to an MSE `SourceBuffer`, queued for demux/decode pumping.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct MseAppendedChunk {
    pub(crate) mime_type: String,
    pub(crate) bytes: Vec<u8>,
}

/// Drain all queued MSE `SourceBuffer.appendBuffer` chunks from `vm`'s [`MediaStore`].
#[allow(dead_code)]
pub(crate) fn take_mse_appended_chunks(vm: &mut Vm) -> Vec<MseAppendedChunk> {
    let Some(store) = get_vm_data_mut::<MediaStore>(vm) else {
        return Vec::new();
    };
    store.mse_chunk_bytes = 0;
    std::mem::take(&mut store.mse_chunks)
}

/// Internal state for a single `SourceBuffer`.
#[derive(Debug, Clone)]
pub(crate) struct SourceBufferState {
    pub(crate) doc_id: Option<u32>,
    pub(crate) _mime: String,
    pub(crate) byte_len: usize,
    pub(crate) buffered: Vec<(f64, f64)>,
    pub(crate) event_depth: u32,
}

/// Internal state for a `MediaSource` instance.
#[derive(Debug, Clone)]
pub(crate) struct MediaSourceState {
    pub(crate) ready_state: &'static str,
    pub(crate) duration: f64,
    pub(crate) video_width: Option<u32>,
    pub(crate) video_height: Option<u32>,
    pub(crate) source_buffers: Vec<Rc<RefCell<SourceBufferState>>>,
}

impl Default for MediaSourceState {
    fn default() -> Self {
        Self {
            ready_state: "open",
            duration: f64::NAN,
            video_width: None,
            video_height: None,
            source_buffers: Vec::new(),
        }
    }
}

impl MediaSourceState {
    pub(crate) fn total_bytes(&self) -> usize {
        self.source_buffers.iter().fold(0usize, |acc, sb| {
            let n = sb.try_borrow().map_or(0, |s| s.byte_len);
            acc.saturating_add(n)
        })
    }

    pub(crate) fn combined_buffered(&self) -> Vec<(f64, f64)> {
        let mut ranges = Vec::new();
        for sb in &self.source_buffers {
            if let Ok(guard) = sb.try_borrow() {
                ranges.extend_from_slice(&guard.buffered);
            }
        }
        if ranges.len() <= 1 {
            return ranges;
        }
        ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        merged
    }
}

#[derive(Clone)]
struct MediaSourceHandle {
    state: Rc<RefCell<MediaSourceState>>,
}

impl HostData for MediaSourceHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct SourceBufferHandle {
    parent: Rc<RefCell<MediaSourceState>>,
    state: Rc<RefCell<SourceBufferState>>,
}

impl HostData for SourceBufferHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Register the global `MediaSource` constructor and `MediaSource.isTypeSupported`.
pub(crate) fn install_media_source_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor_handle, proto) = vm.create_constructor(Box::new(ms_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "MediaSource")?;
    define_method(
        vm,
        ctor_handle,
        "isTypeSupported",
        Box::new(ms_is_type_supported),
    )?;
    let ctor_val = JsValue::from_handle(ctor_handle);
    set_prop(vm, window, "MediaSource", ctor_val)?;
    vm.set_global("MediaSource", ctor_val);
    Ok(())
}

/// Native `URL.createObjectURL(blobOrMediaSource)` implementation.
pub(crate) fn url_create_object_url(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("createObjectURL requires Blob or MediaSource"))?;
    if let Some(url) = register_blob_url(vm, obj)? {
        return js_str(vm, &url);
    }
    let ms_state = vm
        .host_data::<MediaSourceHandle>(obj)
        .ok_or_else(|| type_error("createObjectURL requires Blob or MediaSource"))?
        .state
        .clone();
    let store = get_vm_data_mut::<MediaStore>(vm)
        .ok_or_else(|| type_error("media store not initialized"))?;
    if store.object_urls.len() >= MAX_OBJECT_URLS {
        return Err(dom_exception(
            "QuotaExceededError",
            "Maximum number of MediaSource object URLs exceeded",
        ));
    }
    store.next_url_id = store.next_url_id.wrapping_add(1);
    let url = format!("blob:axp-media/{}", store.next_url_id);
    store.object_urls.insert(url.clone(), ms_state);
    js_str(vm, &url)
}

/// Native `URL.revokeObjectURL(url)` implementation.
pub(crate) fn url_revoke_object_url(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    revoke_blob_url(vm, &url);
    if let Some(store) = get_vm_data_mut::<MediaStore>(vm) {
        store.object_urls.remove(&url);
    }
    Ok(js_undef())
}

fn ms_is_type_supported(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mime = arg_str(vm, args, 0);
    Ok(js_bool(!can_play_mime(&mime).is_empty()))
}

fn ms_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = Rc::new(RefCell::new(MediaSourceState::default()));
    let obj = install_host_data_object(vm, vm.object_proto(), MediaSourceHandle { state })?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(ms_get_ready_state)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "duration",
        Some(Box::new(ms_get_duration)),
        Some(Box::new(ms_set_duration)),
    )?;
    define_accessor(
        vm,
        obj,
        "sourceBuffers",
        Some(Box::new(ms_get_source_buffers)),
        None,
    )?;
    define_method(vm, obj, "addSourceBuffer", Box::new(ms_add_source_buffer))?;
    define_method(vm, obj, "endOfStream", Box::new(ms_end_of_stream))?;
    Ok(JsValue::from_handle(obj))
}

fn ms_handle(vm: &Vm, this: JsValue) -> EcmaResult<Rc<RefCell<MediaSourceState>>> {
    get_this_data::<MediaSourceHandle>(vm, this)
        .map(|h| h.state.clone())
        .ok_or_else(|| type_error("invalid MediaSource receiver"))
}

fn ms_get_ready_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rc = ms_handle(vm, this)?;
    let ready = rc
        .try_borrow()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?
        .ready_state;
    js_str(vm, ready)
}

fn ms_get_duration(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rc = ms_handle(vm, this)?;
    let dur = rc
        .try_borrow()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?
        .duration;
    Ok(js_num(dur))
}

fn ms_set_duration(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let rc = ms_handle(vm, this)?;
    let mut state = rc
        .try_borrow_mut()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?;
    if val.is_finite() && val >= 0.0 {
        state.duration = val;
    }
    Ok(js_undef())
}

fn ms_get_source_buffers(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rc = ms_handle(vm, this)?;
    let sbs = rc
        .try_borrow()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?
        .source_buffers
        .clone();
    let mut elems = Vec::with_capacity(sbs.len());
    for sb in sbs {
        let obj = build_source_buffer_object(rc.clone(), sb, vm)?;
        elems.push(JsValue::from_handle(obj));
    }
    let arr = alloc_array(vm, elems)?;
    Ok(JsValue::from_handle(arr))
}

fn ms_add_source_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mime = arg_str(vm, args, 0);
    if can_play_mime(&mime).is_empty() {
        return Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported MIME type `{mime}`"),
        ));
    }
    let rc = ms_handle(vm, this)?;
    let sb = Rc::new(RefCell::new(SourceBufferState {
        doc_id: active_doc_id(vm),
        _mime: mime,
        byte_len: 0,
        buffered: Vec::new(),
        event_depth: 0,
    }));
    let full = {
        let mut state = rc
            .try_borrow_mut()
            .map_err(|_| type_error("MediaSource re-entrancy error"))?;
        if state.source_buffers.len() >= MAX_SOURCE_BUFFERS {
            true
        } else {
            state.source_buffers.push(sb.clone());
            false
        }
    };
    if full {
        return Err(dom_exception(
            "QuotaExceededError",
            "Maximum number of SourceBuffers (16) exceeded",
        ));
    }
    let obj = build_source_buffer_object(rc, sb, vm)?;
    Ok(JsValue::from_handle(obj))
}

fn ms_end_of_stream(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rc = ms_handle(vm, this)?;
    let mut state = rc
        .try_borrow_mut()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?;
    state.ready_state = "ended";
    Ok(js_undef())
}

fn build_source_buffer_object(
    parent: Rc<RefCell<MediaSourceState>>,
    state: Rc<RefCell<SourceBufferState>>,
    vm: &mut Vm,
) -> EcmaResult<Handle> {
    let obj =
        install_host_data_object(vm, vm.object_proto(), SourceBufferHandle { parent, state })?;
    define_accessor(vm, obj, "buffered", Some(Box::new(sb_get_buffered)), None)?;
    define_accessor(vm, obj, "updating", Some(Box::new(sb_get_updating)), None)?;
    define_method(vm, obj, "appendBuffer", Box::new(sb_append_buffer))?;
    define_method(vm, obj, "addEventListener", Box::new(sb_add_event_listener))?;
    Ok(obj)
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(CellRef::Function(_) | CellRef::NativeFn(_))
        )
    })
}

fn sb_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    if event_type.len() > MAX_SB_EVENT_TYPE_BYTES {
        return Err(type_error(
            "SourceBuffer event type exceeds maximum length (64 bytes)",
        ));
    }
    let cb = arg(args, 1);
    if !is_callable(vm, cb) {
        return Ok(js_undef());
    }
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid SourceBuffer receiver"))?;
    let key = format!("__axp_sb_on_{event_type}");
    let existing = get_prop(vm, obj, &key)?;
    let arr_handle = match existing.as_handle() {
        Some(h) if vm.heap.array(h).is_some() => h,
        _ => {
            let created = alloc_array(vm, Vec::new())?;
            set_prop(vm, obj, &key, JsValue::from_handle(created))?;
            created
        }
    };
    if let Some(mut items) = vm.heap.array_mut(arr_handle) {
        if items.len() >= MAX_SB_LISTENERS {
            return Err(dom_exception(
                "QuotaExceededError",
                "Maximum SourceBuffer event listeners (32) exceeded",
            ));
        }
        items.push(cb);
    }
    Ok(js_undef())
}

struct EventDepthGuard {
    state: Rc<RefCell<SourceBufferState>>,
}

impl Drop for EventDepthGuard {
    fn drop(&mut self) {
        if let Ok(mut sb) = self.state.try_borrow_mut() {
            sb.event_depth = sb.event_depth.saturating_sub(1);
        }
    }
}

fn sb_fire_event(
    this_obj: Handle,
    sb_rc: &Rc<RefCell<SourceBufferState>>,
    event_type: &str,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let (doc_id, depth_exceeded) = {
        let mut sb = sb_rc
            .try_borrow_mut()
            .map_err(|_| type_error("SourceBuffer re-entrancy error"))?;
        if sb.event_depth >= MAX_SB_EVENT_DEPTH {
            (sb.doc_id, true)
        } else {
            sb.event_depth = sb.event_depth.saturating_add(1);
            (sb.doc_id, false)
        }
    };
    if depth_exceeded {
        return Err(dom_exception(
            "InvalidStateError",
            "SourceBuffer event dispatch depth exceeded",
        ));
    }
    let _depth_guard = EventDepthGuard {
        state: sb_rc.clone(),
    };
    let key = format!("__axp_sb_on_{event_type}");
    let listeners = get_prop(vm, this_obj, &key)?;
    let callbacks: Vec<JsValue> = match listeners.as_handle().and_then(|h| vm.heap.array(h)) {
        Some(arr) => arr.to_vec(),
        None => return Ok(()),
    };
    let event = alloc_object(vm)?;
    let type_val = js_str(vm, event_type)?;
    set_prop(vm, event, "type", type_val)?;
    let event_val = JsValue::from_handle(event);
    let this_val = JsValue::from_handle(this_obj);
    for cb in callbacks {
        if is_callable(vm, cb) {
            let _ = call_in_doc(vm, doc_id, cb, this_val, &[event_val])?;
        }
    }
    Ok(())
}

fn sync_attached_elements_ready_state(
    parent_rc: &Rc<RefCell<MediaSourceState>>,
    probed: Option<&MediaMetadata>,
    vm: &mut Vm,
) {
    let Ok(ms) = parent_rc.try_borrow() else {
        return;
    };
    let max_end = ms
        .combined_buffered()
        .into_iter()
        .map(|(_, e)| e)
        .fold(0.0_f64, f64::max);
    let (ended, ms_dur, ms_w, ms_h) = (
        ms.ready_state == "ended",
        ms.duration,
        ms.video_width,
        ms.video_height,
    );
    drop(ms);
    let has_meta = probed.is_some() || ms_dur.is_finite();
    if max_end <= 0.0 && !has_meta {
        return;
    }
    let next_state = if max_end >= 1.0 || ended || (probed.is_some() && max_end > 0.0) {
        HAVE_ENOUGH_DATA
    } else if max_end > 0.0 {
        HAVE_CURRENT_DATA
    } else {
        HAVE_METADATA
    };
    let mut events_to_fire = Vec::new();
    if let Some(store) = get_vm_data_mut::<MediaStore>(vm) {
        let urls: Vec<String> = store
            .object_urls
            .iter()
            .filter(|(_, rc)| Rc::ptr_eq(rc, parent_rc))
            .map(|(u, _)| u.clone())
            .collect();
        if urls.is_empty() {
            return;
        }
        for (&slot, elem) in &mut store.elements {
            if !urls.iter().any(|u| u == &elem.src) {
                continue;
            }
            let (prev_ready, had_meta) = (elem.ready_state, elem.metadata_loaded);
            if ms_dur.is_finite() && ms_dur > 0.0 {
                elem.duration = ms_dur;
            }
            if let Some(w) = ms_w {
                elem.video_width = w;
            }
            if let Some(h) = ms_h {
                elem.video_height = h;
            }
            elem.ready_state = elem.ready_state.max(next_state);
            let fire_meta = !had_meta && has_meta && elem.ready_state >= HAVE_METADATA;
            if fire_meta {
                elem.metadata_loaded = true;
            }
            let fire_canplay =
                prev_ready < HAVE_FUTURE_DATA && elem.ready_state >= HAVE_FUTURE_DATA;
            if (fire_meta || fire_canplay) && elem.generation > 0 {
                events_to_fire.push((
                    ElementHandle {
                        doc_id: elem.doc_id,
                        slot,
                        generation: elem.generation,
                    },
                    fire_meta,
                    fire_canplay,
                ));
            }
        }
    }
    for (handle, fire_meta, fire_canplay) in events_to_fire {
        if fire_meta {
            let _ = dispatch_event_on_handle(handle.clone(), "loadedmetadata", vm);
        }
        if fire_canplay {
            let _ = dispatch_event_on_handle(handle, "canplay", vm);
        }
    }
}

fn sb_get_updating(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

fn sb_get_buffered(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let sb = get_this_data::<SourceBufferHandle>(vm, this)
        .ok_or_else(|| type_error("invalid SourceBuffer receiver"))?
        .state
        .clone();
    let ranges = sb
        .try_borrow()
        .map_err(|_| type_error("SourceBuffer re-entrancy error"))?
        .buffered
        .clone();
    let obj = build_time_ranges_object(ranges, vm)?;
    Ok(JsValue::from_handle(obj))
}

fn buffer_byte_length(vm: &Vm, val: JsValue) -> EcmaResult<usize> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("appendBuffer requires ArrayBuffer or TypedArray"))?;
    match vm.heap.cell(handle) {
        Some(CellRef::ArrayBuffer(ab)) => Ok(ab.data.len()),
        Some(CellRef::TypedArray(ta)) => {
            if vm.heap.buffer_bytes(ta.buffer).is_none() {
                return Err(type_error("ArrayBuffer is detached"));
            }
            Ok(ta.length.saturating_mul(ta.kind.byte_width()))
        }
        _ => Err(type_error(
            "appendBuffer requires ArrayBuffer or TypedArray",
        )),
    }
}

fn extract_buffer_bytes(vm: &Vm, val: JsValue) -> EcmaResult<Vec<u8>> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("appendBuffer requires ArrayBuffer or TypedArray"))?;
    match vm.heap.cell(handle) {
        Some(CellRef::ArrayBuffer(ab)) => Ok(ab.data.clone()),
        Some(CellRef::TypedArray(ta)) => {
            let backing = vm
                .heap
                .buffer_bytes(ta.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let byte_len = ta.length.saturating_mul(ta.kind.byte_width());
            let end = ta.byte_offset.saturating_add(byte_len);
            let slice = backing
                .get(ta.byte_offset..end)
                .ok_or_else(|| type_error("TypedArray view exceeds ArrayBuffer bounds"))?;
            Ok(slice.to_vec())
        }
        _ => Err(type_error(
            "appendBuffer requires ArrayBuffer or TypedArray",
        )),
    }
}

fn sb_append_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data_arg = arg(args, 0);
    let add_len = buffer_byte_length(vm, data_arg)?;
    let (parent_rc, sb_rc) = {
        let handle = get_this_data::<SourceBufferHandle>(vm, this)
            .ok_or_else(|| type_error("invalid SourceBuffer receiver"))?;
        (handle.parent.clone(), handle.state.clone())
    };
    let total_bytes = parent_rc
        .try_borrow()
        .map_err(|_| type_error("MediaSource re-entrancy error"))?
        .total_bytes();
    if total_bytes.saturating_add(add_len) > MAX_MSE_TOTAL_BYTES {
        return Err(dom_exception(
            "QuotaExceededError",
            "SourceBuffer byte quota (16 MiB) exceeded",
        ));
    }
    let chunk_bytes = extract_buffer_bytes(vm, data_arg)?;
    let probed = probe_media_metadata(&chunk_bytes);
    if let Some(meta) = &probed
        && let Ok(mut ms) = parent_rc.try_borrow_mut()
    {
        if let Some(d) = meta.duration_secs
            && d.is_finite()
            && d > 0.0
        {
            ms.duration = d;
        }
        if let Some(w) = meta.width {
            ms.video_width = Some(w);
        }
        if let Some(h) = meta.height {
            ms.video_height = Some(h);
        }
    }
    let sb_obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid SourceBuffer receiver"))?;
    let mime_type = {
        let mut sb = sb_rc
            .try_borrow_mut()
            .map_err(|_| type_error("SourceBuffer re-entrancy error"))?;
        sb.byte_len = sb.byte_len.saturating_add(add_len);
        if let Some(d) = probed
            .as_ref()
            .and_then(|m| m.duration_secs)
            .filter(|d| d.is_finite() && *d > 0.0)
        {
            sb.buffered = vec![(0.0, d)];
        } else if sb.byte_len > 0 {
            let end = (sb.byte_len as f64 / BYTES_PER_SECOND_ESTIMATE).max(0.001);
            sb.buffered = vec![(0.0, end)];
        }
        sb._mime.clone()
    };
    if let Some(store) = get_vm_data_mut::<MediaStore>(vm)
        && store.mse_chunks.len() < MAX_MSE_PENDING_CHUNKS
        && store.mse_chunk_bytes.saturating_add(chunk_bytes.len()) <= MAX_MSE_TOTAL_BYTES
    {
        store.mse_chunk_bytes = store.mse_chunk_bytes.saturating_add(chunk_bytes.len());
        store.mse_chunks.push(MseAppendedChunk {
            mime_type,
            bytes: chunk_bytes,
        });
    }
    sync_attached_elements_ready_state(&parent_rc, probed.as_ref(), vm);
    sb_fire_event(sb_obj, &sb_rc, "updateend", vm)?;
    Ok(js_undef())
}
