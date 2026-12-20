//! Media Source Extensions (`MediaSource`, `SourceBuffer`, `TimeRanges`) and object URLs.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::{JsArray, JsArrayBuffer, JsTypedArray};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::make_accessor_fn;
use crate::js::media_api::{MediaStore, can_play_mime};
use crate::js::web_apis::make_dom_exception_error;

/// Aggregate byte quota for all `SourceBuffer` appends within one `MediaSource` (`16 MiB`).
const MAX_MSE_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const BYTES_PER_SECOND_ESTIMATE: f64 = 65_536.0;

/// Internal state for a single `SourceBuffer`.
#[derive(Debug, Clone)]
pub(crate) struct SourceBufferState {
    pub(crate) _mime: String,
    pub(crate) byte_len: usize,
    pub(crate) buffered: Vec<(f64, f64)>,
}

/// Internal state for a `MediaSource` instance.
#[derive(Debug, Clone)]
pub(crate) struct MediaSourceState {
    pub(crate) ready_state: &'static str,
    pub(crate) duration: f64,
    pub(crate) source_buffers: Vec<Rc<RefCell<SourceBufferState>>>,
}

impl Default for MediaSourceState {
    fn default() -> Self {
        Self {
            ready_state: "open",
            duration: f64::NAN,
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

#[derive(Clone, Trace, Finalize, JsData)]
struct MediaSourceHandle {
    #[unsafe_ignore_trace]
    state: Rc<RefCell<MediaSourceState>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct SourceBufferHandle {
    #[unsafe_ignore_trace]
    parent: Rc<RefCell<MediaSourceState>>,
    #[unsafe_ignore_trace]
    state: Rc<RefCell<SourceBufferState>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct TimeRangesData {
    #[unsafe_ignore_trace]
    ranges: Vec<(f64, f64)>,
}

/// Register the global `MediaSource` constructor and `MediaSource.isTypeSupported`.
pub(crate) fn install_media_source_api(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    let ctor = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(ms_ctor))
        .name(js_string!("MediaSource"))
        .length(0)
        .constructor(true)
        .build();
    let is_supported = make_accessor_fn(context, "isTypeSupported", 1, ms_is_type_supported);
    ctor.set(js_string!("isTypeSupported"), is_supported, false, context)?;
    window_obj.set(js_string!("MediaSource"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("MediaSource"), ctor, Attribute::all())?;
    Ok(())
}

/// Native `URL.createObjectURL(mediaSource)` implementation.
pub(crate) fn url_create_object_url(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let obj = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("createObjectURL requires MediaSource"))?;
    let ms_state = obj
        .downcast_ref::<MediaSourceHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("createObjectURL requires MediaSource"))?
        .state
        .clone();
    const MAX_OBJECT_URLS: usize = 256;
    let url = {
        let store = context
            .get_data::<MediaStore>()
            .ok_or_else(|| JsNativeError::error().with_message("media store not initialized"))?;
        let mut map = store
            .object_urls
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("media store re-entrancy error"))?;
        if map.len() >= MAX_OBJECT_URLS {
            None
        } else {
            let id = store.next_url_id.get().wrapping_add(1);
            store.next_url_id.set(id);
            let url = format!("blob:axp-media/{id}");
            map.insert(url.clone(), ms_state);
            Some(url)
        }
    };
    let Some(url) = url else {
        return Err(make_dom_exception_error(
            context,
            "Maximum number of MediaSource object URLs exceeded",
            "QuotaExceededError",
        ));
    };
    Ok(JsString::from(url).into())
}

/// Native `URL.revokeObjectURL(url)` implementation.
pub(crate) fn url_revoke_object_url(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let url = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    if let Some(store) = context.get_data::<MediaStore>()
        && let Ok(mut map) = store.object_urls.try_borrow_mut()
    {
        map.remove(&url);
    }
    Ok(JsValue::undefined())
}

/// Build a JS `TimeRanges` object exposing `length`, `start(index)`, and `end(index)`.
pub(crate) fn build_time_ranges_object(ranges: Vec<(f64, f64)>, context: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let len_g = make_accessor_fn(context, "get length", 0, tr_get_length);
    ObjectInitializer::with_native_data(TimeRangesData { ranges }, context)
        .accessor(js_string!("length"), Some(len_g), None, attrs)
        .function(
            NativeFunction::from_fn_ptr(tr_start),
            js_string!("start"),
            1,
        )
        .function(NativeFunction::from_fn_ptr(tr_end), js_string!("end"), 1)
        .build()
}

fn tr_get_length(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid TimeRanges receiver"))?;
    let data = obj
        .downcast_ref::<TimeRangesData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid TimeRanges receiver"))?;
    Ok(JsValue::from(data.ranges.len() as u32))
}

fn tr_bound(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    end: bool,
) -> JsResult<JsValue> {
    let idx = args.get_or_undefined(0).to_u32(context)? as usize;
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid TimeRanges receiver"))?;
    let range = obj
        .downcast_ref::<TimeRangesData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid TimeRanges receiver"))?
        .ranges
        .get(idx)
        .copied();
    let Some((s, e)) = range else {
        return Err(make_dom_exception_error(
            context,
            "TimeRanges index out of bounds",
            "IndexSizeError",
        ));
    };
    Ok(JsValue::from(if end { e } else { s }))
}

fn tr_start(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    tr_bound(this, args, context, false)
}

fn tr_end(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    tr_bound(this, args, context, true)
}

fn ms_is_type_supported(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let mime = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    Ok(JsValue::from(!can_play_mime(&mime).is_empty()))
}

fn ms_ctor(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let state = Rc::new(RefCell::new(MediaSourceState::default()));
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let ready_g = make_accessor_fn(context, "get readyState", 0, ms_get_ready_state);
    let dur_g = make_accessor_fn(context, "get duration", 0, ms_get_duration);
    let dur_s = make_accessor_fn(context, "set duration", 1, ms_set_duration);
    let sbs_g = make_accessor_fn(context, "get sourceBuffers", 0, ms_get_source_buffers);

    let obj = ObjectInitializer::with_native_data(MediaSourceHandle { state }, context)
        .accessor(js_string!("readyState"), Some(ready_g), None, attrs)
        .accessor(js_string!("duration"), Some(dur_g), Some(dur_s), attrs)
        .accessor(js_string!("sourceBuffers"), Some(sbs_g), None, attrs)
        .function(
            NativeFunction::from_fn_ptr(ms_add_source_buffer),
            js_string!("addSourceBuffer"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(ms_end_of_stream),
            js_string!("endOfStream"),
            0,
        )
        .build();
    Ok(obj.into())
}

fn ms_handle(this: &JsValue) -> JsResult<Rc<RefCell<MediaSourceState>>> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaSource receiver"))?;
    let handle = obj
        .downcast_ref::<MediaSourceHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid MediaSource receiver"))?;
    Ok(handle.state.clone())
}

fn ms_get_ready_state(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let rc = ms_handle(this)?;
    let state = rc
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
    Ok(JsString::from(state.ready_state).into())
}

fn ms_get_duration(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let rc = ms_handle(this)?;
    let state = rc
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
    Ok(JsValue::from(state.duration))
}

fn ms_set_duration(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let val = args.get_or_undefined(0).to_number(context)?;
    let rc = ms_handle(this)?;
    let mut state = rc
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
    if val.is_finite() && val >= 0.0 {
        state.duration = val;
    }
    Ok(JsValue::undefined())
}

fn ms_get_source_buffers(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let rc = ms_handle(this)?;
    let sbs = {
        let state = rc
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
        state.source_buffers.clone()
    };
    let arr = JsArray::new(context);
    for sb in sbs {
        arr.push(build_source_buffer_object(rc.clone(), sb, context), context)?;
    }
    Ok(arr.into())
}

fn ms_add_source_buffer(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let mime = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    if can_play_mime(&mime).is_empty() {
        return Err(make_dom_exception_error(
            context,
            &format!("unsupported MIME type `{mime}`"),
            "NotSupportedError",
        ));
    }
    let rc = ms_handle(this)?;
    let sb = Rc::new(RefCell::new(SourceBufferState {
        _mime: mime,
        byte_len: 0,
        buffered: Vec::new(),
    }));
    {
        let mut state = rc
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
        state.source_buffers.push(sb.clone());
    }
    Ok(build_source_buffer_object(rc, sb, context).into())
}

fn ms_end_of_stream(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let rc = ms_handle(this)?;
    let mut state = rc
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?;
    state.ready_state = "ended";
    Ok(JsValue::undefined())
}

fn build_source_buffer_object(
    parent: Rc<RefCell<MediaSourceState>>,
    state: Rc<RefCell<SourceBufferState>>,
    context: &mut Context,
) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let buf_g = make_accessor_fn(context, "get buffered", 0, sb_get_buffered);
    let upd_g = make_accessor_fn(context, "get updating", 0, sb_get_updating);
    ObjectInitializer::with_native_data(SourceBufferHandle { parent, state }, context)
        .accessor(js_string!("buffered"), Some(buf_g), None, attrs)
        .accessor(js_string!("updating"), Some(upd_g), None, attrs)
        .function(
            NativeFunction::from_fn_ptr(sb_append_buffer),
            js_string!("appendBuffer"),
            1,
        )
        .build()
}

fn sb_get_updating(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(false))
}

fn sb_get_buffered(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid SourceBuffer receiver"))?;
    let sb = obj
        .downcast_ref::<SourceBufferHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid SourceBuffer receiver"))?
        .state
        .clone();
    let ranges = sb
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("SourceBuffer re-entrancy error"))?
        .buffered
        .clone();
    Ok(build_time_ranges_object(ranges, context).into())
}

fn buffer_byte_length(val: &JsValue, context: &mut Context) -> JsResult<usize> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("appendBuffer requires ArrayBuffer or TypedArray")
            .into());
    };
    if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
        let data = ab
            .data()
            .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
        return Ok(data.len());
    }
    let typed = JsTypedArray::from_object(obj)?;
    typed.byte_length(context)
}

fn sb_append_buffer(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let add_len = buffer_byte_length(args.get_or_undefined(0), context)?;
    let (parent_rc, sb_rc) = {
        let obj = this
            .as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid SourceBuffer receiver"))?;
        let handle = obj
            .downcast_ref::<SourceBufferHandle>()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid SourceBuffer receiver"))?;
        (handle.parent.clone(), handle.state.clone())
    };
    let total_bytes = parent_rc
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("MediaSource re-entrancy error"))?
        .total_bytes();
    if total_bytes.saturating_add(add_len) > MAX_MSE_TOTAL_BYTES {
        return Err(make_dom_exception_error(
            context,
            "SourceBuffer byte quota (16 MiB) exceeded",
            "QuotaExceededError",
        ));
    }
    let mut sb = sb_rc
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("SourceBuffer re-entrancy error"))?;
    sb.byte_len = sb.byte_len.saturating_add(add_len);
    if sb.byte_len > 0 {
        let end = (sb.byte_len as f64 / BYTES_PER_SECOND_ESTIMATE).max(0.001);
        sb.buffered = vec![(0.0, end)];
    }
    Ok(JsValue::undefined())
}
