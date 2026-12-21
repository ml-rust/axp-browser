//! In-page `<video>` / `<audio>` `HTMLMediaElement` bindings and `MediaStore`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsPromise;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsResult, JsString, JsValue, NativeFunction,
    Trace, js_string,
};

use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, with_bridge};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::media_mse::{MediaSourceState, build_time_ranges_object};

const MIN_PLAYBACK_RATE: f64 = 0.25;
const MAX_PLAYBACK_RATE: f64 = 4.0;
const NETWORK_EMPTY: u32 = 0;
const NETWORK_IDLE: u32 = 1;
const HAVE_NOTHING: u32 = 0;
const HAVE_METADATA: u32 = 1;
const HAVE_CURRENT_DATA: u32 = 2;
const HAVE_ENOUGH_DATA: u32 = 4;

/// Per-element state for `<video>` and `<audio>` nodes.
#[derive(Debug, Clone)]
pub(crate) struct MediaElementState {
    pub(crate) src: String,
    pub(crate) current_src: String,
    pub(crate) paused: bool,
    pub(crate) ended: bool,
    pub(crate) muted: bool,
    pub(crate) volume: f64,
    pub(crate) playback_rate: f64,
    pub(crate) current_time: f64,
    pub(crate) duration: f64,
    pub(crate) ready_state: u32,
    pub(crate) network_state: u32,
    pub(crate) video_width: u32,
    pub(crate) video_height: u32,
    pub(crate) buffered: Vec<(f64, f64)>,
}

impl Default for MediaElementState {
    fn default() -> Self {
        Self {
            src: String::new(),
            current_src: String::new(),
            paused: true,
            ended: false,
            muted: false,
            volume: 1.0,
            playback_rate: 1.0,
            current_time: 0.0,
            duration: f64::NAN,
            ready_state: HAVE_NOTHING,
            network_state: NETWORK_EMPTY,
            video_width: 0,
            video_height: 0,
            buffered: Vec::new(),
        }
    }
}

/// Realm-scoped storage for `HTMLMediaElement` states and `MediaSource` object URLs.
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct MediaStore {
    #[unsafe_ignore_trace]
    pub(crate) elements: RefCell<HashMap<u32, MediaElementState>>,
    #[unsafe_ignore_trace]
    pub(crate) object_urls: RefCell<HashMap<String, Rc<RefCell<MediaSourceState>>>>,
    #[unsafe_ignore_trace]
    pub(crate) next_url_id: Cell<u64>,
}

/// Insert a fresh [`MediaStore`] into `context`.
pub(crate) fn install_media_store(context: &mut Context) {
    context.insert_data(MediaStore::default());
}

/// Return `true` if `tag` is `<video>` or `<audio>` (ASCII case-insensitive).
pub(crate) fn is_media_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("audio")
}

/// Check whether `mime` is a recognized audio/video MIME type.
pub(crate) fn can_play_mime(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let has_codecs = mime.to_ascii_lowercase().contains("codecs=");
    let supported = matches!(
        base.as_str(),
        "video/mp4"
            | "video/webm"
            | "video/ogg"
            | "audio/mp4"
            | "audio/mpeg"
            | "audio/webm"
            | "audio/ogg"
            | "audio/wav"
            | "audio/x-wav"
            | "audio/aac"
            | "audio/flac"
            | "audio/opus"
    );
    if !supported {
        ""
    } else if has_codecs {
        "probably"
    } else {
        "maybe"
    }
}

/// Pre-built JS accessor functions for `HTMLMediaElement` (created before borrowing `ObjectInitializer`).
pub(crate) struct MediaAccessors {
    src_g: boa_engine::object::builtins::JsFunction,
    src_s: boa_engine::object::builtins::JsFunction,
    cur_src_g: boa_engine::object::builtins::JsFunction,
    paused_g: boa_engine::object::builtins::JsFunction,
    ended_g: boa_engine::object::builtins::JsFunction,
    muted_g: boa_engine::object::builtins::JsFunction,
    muted_s: boa_engine::object::builtins::JsFunction,
    vol_g: boa_engine::object::builtins::JsFunction,
    vol_s: boa_engine::object::builtins::JsFunction,
    rate_g: boa_engine::object::builtins::JsFunction,
    rate_s: boa_engine::object::builtins::JsFunction,
    time_g: boa_engine::object::builtins::JsFunction,
    time_s: boa_engine::object::builtins::JsFunction,
    dur_g: boa_engine::object::builtins::JsFunction,
    ready_g: boa_engine::object::builtins::JsFunction,
    net_g: boa_engine::object::builtins::JsFunction,
    vw_g: boa_engine::object::builtins::JsFunction,
    vh_g: boa_engine::object::builtins::JsFunction,
    buf_g: boa_engine::object::builtins::JsFunction,
    mk_g: boa_engine::object::builtins::JsFunction,
}

/// Build `HTMLMediaElement` accessor functions on `context`.
pub(crate) fn build_media_accessors(context: &mut Context) -> MediaAccessors {
    MediaAccessors {
        src_g: make_accessor_fn(context, "get src", 0, media_get_src),
        src_s: make_accessor_fn(context, "set src", 1, media_set_src),
        cur_src_g: make_accessor_fn(context, "get currentSrc", 0, media_get_current_src),
        paused_g: make_accessor_fn(context, "get paused", 0, media_get_paused),
        ended_g: make_accessor_fn(context, "get ended", 0, media_get_ended),
        muted_g: make_accessor_fn(context, "get muted", 0, media_get_muted),
        muted_s: make_accessor_fn(context, "set muted", 1, media_set_muted),
        vol_g: make_accessor_fn(context, "get volume", 0, media_get_volume),
        vol_s: make_accessor_fn(context, "set volume", 1, media_set_volume),
        rate_g: make_accessor_fn(context, "get playbackRate", 0, media_get_playback_rate),
        rate_s: make_accessor_fn(context, "set playbackRate", 1, media_set_playback_rate),
        time_g: make_accessor_fn(context, "get currentTime", 0, media_get_current_time),
        time_s: make_accessor_fn(context, "set currentTime", 1, media_set_current_time),
        dur_g: make_accessor_fn(context, "get duration", 0, media_get_duration),
        ready_g: make_accessor_fn(context, "get readyState", 0, media_get_ready_state),
        net_g: make_accessor_fn(context, "get networkState", 0, media_get_network_state),
        vw_g: make_accessor_fn(context, "get videoWidth", 0, media_get_video_width),
        vh_g: make_accessor_fn(context, "get videoHeight", 0, media_get_video_height),
        buf_g: make_accessor_fn(context, "get buffered", 0, media_get_buffered),
        mk_g: make_accessor_fn(context, "get mediaKeys", 0, media_get_media_keys),
    }
}

/// Attach `HTMLMediaElement` methods and accessors to `builder` for `<video>`/`<audio>`.
pub(crate) fn attach_media_element_api(builder: &mut ObjectInitializer<'_>, acc: MediaAccessors) {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    builder
        .function(
            NativeFunction::from_fn_ptr(media_play),
            js_string!("play"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(media_pause),
            js_string!("pause"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(media_load),
            js_string!("load"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(media_can_play_type),
            js_string!("canPlayType"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(media_set_media_keys),
            js_string!("setMediaKeys"),
            1,
        )
        .accessor(js_string!("src"), Some(acc.src_g), Some(acc.src_s), attrs)
        .accessor(js_string!("currentSrc"), Some(acc.cur_src_g), None, attrs)
        .accessor(js_string!("paused"), Some(acc.paused_g), None, attrs)
        .accessor(js_string!("ended"), Some(acc.ended_g), None, attrs)
        .accessor(
            js_string!("muted"),
            Some(acc.muted_g),
            Some(acc.muted_s),
            attrs,
        )
        .accessor(
            js_string!("volume"),
            Some(acc.vol_g),
            Some(acc.vol_s),
            attrs,
        )
        .accessor(
            js_string!("playbackRate"),
            Some(acc.rate_g),
            Some(acc.rate_s),
            attrs,
        )
        .accessor(
            js_string!("currentTime"),
            Some(acc.time_g),
            Some(acc.time_s),
            attrs,
        )
        .accessor(js_string!("duration"), Some(acc.dur_g), None, attrs)
        .accessor(js_string!("readyState"), Some(acc.ready_g), None, attrs)
        .accessor(js_string!("networkState"), Some(acc.net_g), None, attrs)
        .accessor(js_string!("videoWidth"), Some(acc.vw_g), None, attrs)
        .accessor(js_string!("videoHeight"), Some(acc.vh_g), None, attrs)
        .accessor(js_string!("buffered"), Some(acc.buf_g), None, attrs)
        .accessor(js_string!("mediaKeys"), Some(acc.mk_g), None, attrs);
}

fn ensure_media_state(
    handle: &ElementHandle,
    context: &Context,
    f: impl FnOnce(&mut MediaElementState),
) -> JsResult<()> {
    let dom_meta = with_doc_dom(context, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        let is_video = node.tag().is_some_and(|t| t.eq_ignore_ascii_case("video"));
        let src_attr = node.attr("src").map(str::to_owned);
        let width_attr = if is_video {
            node.attr("width")
                .and_then(|v| v.trim().parse::<u32>().ok())
        } else {
            None
        };
        let height_attr = if is_video {
            node.attr("height")
                .and_then(|v| v.trim().parse::<u32>().ok())
        } else {
            None
        };
        Some((src_attr, width_attr, height_attr))
    })?;
    let store = context
        .get_data::<MediaStore>()
        .ok_or_else(|| JsNativeError::error().with_message("media store not initialized"))?;
    let mut elements = store
        .elements
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("media store re-entrancy error"))?;
    let entry = elements.entry(handle.slot).or_insert_with(|| {
        let mut st = MediaElementState::default();
        if let Some((src_attr, w_attr, h_attr)) = dom_meta {
            if let Some(src) = src_attr {
                st.current_src.clone_from(&src);
                st.src = src;
                if !st.src.is_empty() {
                    st.ready_state = HAVE_METADATA;
                    st.network_state = NETWORK_IDLE;
                }
            }
            if let Some(w) = w_attr {
                st.video_width = w;
            }
            if let Some(h) = h_attr {
                st.video_height = h;
            }
        }
        st
    });
    f(entry);
    Ok(())
}

fn read_media_state<R>(
    handle: &ElementHandle,
    context: &Context,
    f: impl FnOnce(&MediaElementState) -> R,
) -> JsResult<R> {
    let mut out = None;
    ensure_media_state(handle, context, |st| {
        out = Some(f(st));
    })?;
    out.ok_or_else(|| {
        JsNativeError::error()
            .with_message("media state missing")
            .into()
    })
}

fn media_play(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    ensure_media_state(&handle, context, |st| {
        st.paused = false;
        st.ended = false;
    })?;
    let _ = dispatch_event_on_handle(handle.clone(), "play", context)?;
    let _ = dispatch_event_on_handle(handle, "playing", context)?;
    Ok(JsPromise::resolve(JsValue::undefined(), context).into())
}

fn media_pause(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    ensure_media_state(&handle, context, |st| {
        st.paused = true;
    })?;
    let _ = dispatch_event_on_handle(handle, "pause", context)?;
    Ok(JsValue::undefined())
}

fn media_load(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let dom_src = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("src").map(str::to_owned))
    })?;
    ensure_media_state(&handle, context, |st| {
        st.paused = true;
        st.ended = false;
        st.current_time = 0.0;
        if let Some(src) = dom_src {
            st.current_src.clone_from(&src);
            st.src = src;
        }
        if !st.src.is_empty() {
            st.ready_state = HAVE_METADATA;
            st.network_state = NETWORK_IDLE;
        } else {
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    let _ = dispatch_event_on_handle(handle, "loadstart", context)?;
    Ok(JsValue::undefined())
}

fn media_can_play_type(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let _ = require_live_handle(this, context)?;
    let mime = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    Ok(JsString::from(can_play_mime(&mime)).into())
}

fn media_get_src(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let src = read_media_state(&handle, context, |st| st.src.clone())?;
    Ok(JsString::from(src).into())
}

fn media_set_src(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let src = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&src, max_bytes, "media src")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("src", src.clone());
            state.dom_mutated = true;
        }
    })?;
    ensure_media_state(&handle, context, |st| {
        st.current_src.clone_from(&src);
        st.src = src;
        if !st.src.is_empty() {
            st.ready_state = HAVE_METADATA;
            st.network_state = NETWORK_IDLE;
        } else {
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    Ok(JsValue::undefined())
}

fn media_get_current_src(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let src = read_media_state(&handle, context, |st| st.current_src.clone())?;
    Ok(JsString::from(src).into())
}

fn media_get_paused(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.paused
    })?))
}

fn media_get_ended(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.ended
    })?))
}

fn media_get_muted(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.muted
    })?))
}

fn media_set_muted(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let muted = args.get_or_undefined(0).to_boolean();
    ensure_media_state(&handle, context, |st| {
        st.muted = muted;
    })?;
    Ok(JsValue::undefined())
}

fn media_get_volume(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.volume
    })?))
}

fn media_set_volume(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let raw = args.get_or_undefined(0).to_number(context)?;
    if raw.is_finite() {
        ensure_media_state(&handle, context, |st| {
            st.volume = raw.clamp(0.0, 1.0);
        })?;
    }
    Ok(JsValue::undefined())
}

fn media_get_playback_rate(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.playback_rate
    })?))
}

fn media_set_playback_rate(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let raw = args.get_or_undefined(0).to_number(context)?;
    if raw.is_finite() {
        ensure_media_state(&handle, context, |st| {
            st.playback_rate = raw.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
        })?;
    }
    Ok(JsValue::undefined())
}

fn media_get_current_time(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.current_time
    })?))
}

fn media_set_current_time(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let raw = args.get_or_undefined(0).to_number(context)?;
    if !raw.is_finite() {
        return Ok(JsValue::undefined());
    }
    let effective_duration = resolve_effective_duration(&handle, context)?;
    let clamped = if effective_duration.is_finite() && effective_duration > 0.0 {
        raw.clamp(0.0, effective_duration)
    } else {
        raw.max(0.0)
    };
    ensure_media_state(&handle, context, |st| {
        st.current_time = clamped;
    })?;
    let _ = dispatch_event_on_handle(handle.clone(), "seeking", context)?;
    let _ = dispatch_event_on_handle(handle.clone(), "seeked", context)?;
    let _ = dispatch_event_on_handle(handle, "timeupdate", context)?;
    Ok(JsValue::undefined())
}

fn resolve_effective_duration(handle: &ElementHandle, context: &Context) -> JsResult<f64> {
    let (src, stored_dur) = read_media_state(handle, context, |st| (st.src.clone(), st.duration))?;
    if !src.is_empty()
        && let Some(store) = context.get_data::<MediaStore>()
        && let Ok(urls) = store.object_urls.try_borrow()
        && let Some(ms_rc) = urls.get(&src)
        && let Ok(ms) = ms_rc.try_borrow()
        && ms.duration.is_finite()
    {
        return Ok(ms.duration);
    }
    Ok(stored_dur)
}

fn media_get_duration(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let dur = resolve_effective_duration(&handle, context)?;
    Ok(JsValue::from(dur))
}

fn media_get_ready_state(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let (src, stored_state) =
        read_media_state(&handle, context, |st| (st.src.clone(), st.ready_state))?;
    let effective = if !src.is_empty()
        && let Some(store) = context.get_data::<MediaStore>()
        && let Ok(urls) = store.object_urls.try_borrow()
        && let Some(ms_rc) = urls.get(&src)
        && let Ok(ms) = ms_rc.try_borrow()
    {
        let max_end = ms
            .combined_buffered()
            .into_iter()
            .map(|(_, e)| e)
            .fold(0.0_f64, f64::max);
        if max_end >= 1.0 || (max_end > 0.0 && ms.ready_state == "ended") {
            HAVE_ENOUGH_DATA
        } else if max_end > 0.0 {
            HAVE_CURRENT_DATA
        } else {
            stored_state
        }
    } else {
        stored_state
    };
    Ok(JsValue::from(effective))
}

fn media_get_network_state(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.network_state
    })?))
}

fn media_get_video_width(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.video_width
    })?))
}

fn media_get_video_height(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(JsValue::from(read_media_state(&handle, context, |st| {
        st.video_height
    })?))
}

fn media_get_buffered(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let (src, elem_ranges) =
        read_media_state(&handle, context, |st| (st.src.clone(), st.buffered.clone()))?;
    let ranges = if !src.is_empty()
        && let Some(store) = context.get_data::<MediaStore>()
        && let Ok(urls) = store.object_urls.try_borrow()
        && let Some(ms_rc) = urls.get(&src)
        && let Ok(ms) = ms_rc.try_borrow()
    {
        ms.combined_buffered()
    } else {
        elem_ranges
    };
    Ok(build_time_ranges_object(ranges, context).into())
}

fn media_get_media_keys(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let _ = require_live_handle(this, context)?;
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid HTMLMediaElement receiver"))?;
    let val = obj.get(js_string!("__axp_media_keys"), context)?;
    if val.is_undefined() {
        Ok(JsValue::null())
    } else {
        Ok(val)
    }
}

fn media_set_media_keys(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let _ = require_live_handle(this, context)?;
    let keys = args.get_or_undefined(0);
    let stored = if keys.is_null_or_undefined() {
        JsValue::null()
    } else if crate::js::web_std::is_media_keys_object(keys) {
        keys.clone()
    } else {
        let err =
            JsNativeError::typ().with_message("setMediaKeys requires a MediaKeys object or null");
        return Ok(JsPromise::reject(err, context).into());
    };
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid HTMLMediaElement receiver"))?;
    obj.set(js_string!("__axp_media_keys"), stored, false, context)?;
    Ok(JsPromise::resolve(JsValue::undefined(), context).into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::{JsLimits, eval_script_on_dom_with_fetch};

    #[test]
    fn video_element_playback_controls_and_events() {
        let html = r#"<!doctype html><html><body><video id="v" width="640" height="360"></video><audio id="a"></audio></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var v = document.getElementById('v');
            var events = [];
            v.addEventListener('play', function() { events.push('play'); });
            v.addEventListener('playing', function() { events.push('playing'); });
            v.addEventListener('pause', function() { events.push('pause'); });
            v.addEventListener('seeking', function() { events.push('seeking'); });
            v.addEventListener('seeked', function() { events.push('seeked'); });
            v.addEventListener('timeupdate', function() { events.push('timeupdate'); });
            v.addEventListener('loadstart', function() { events.push('loadstart'); });

            if (!v.paused) throw new Error('expected initial paused=true');
            if (v.videoWidth !== 640 || v.videoHeight !== 360) throw new Error('bad video dims');
            if (v.canPlayType('video/mp4; codecs="avc1.42E01E"') !== 'probably') throw new Error('bad canPlayType probably');
            if (v.canPlayType('video/webm') !== 'maybe') throw new Error('bad canPlayType maybe');
            if (v.canPlayType('application/x-unknown') !== '') throw new Error('bad canPlayType empty');

            v.src = 'https://example.com/clip.mp4';
            if (v.currentSrc !== 'https://example.com/clip.mp4') throw new Error('bad currentSrc');
            if (v.readyState !== 1 || v.networkState !== 1) throw new Error('bad ready/network state');

            v.volume = 2.5;
            if (v.volume !== 1.0) throw new Error('volume not clamped high');
            v.volume = -0.5;
            if (v.volume !== 0.0) throw new Error('volume not clamped low');

            v.playbackRate = 10.0;
            if (v.playbackRate !== 4.0) throw new Error('rate not clamped high');
            v.playbackRate = 0.05;
            if (v.playbackRate !== 0.25) throw new Error('rate not clamped low');

            v.muted = true;
            if (!v.muted) throw new Error('muted not set');

            var p = v.play();
            if (!p || typeof p.then !== 'function') throw new Error('play did not return Promise');
            if (v.paused) throw new Error('expected paused=false after play');

            v.currentTime = -3.0;
            if (v.currentTime !== 0.0) throw new Error('currentTime not clamped low');
            v.currentTime = 4.5;
            if (v.currentTime !== 4.5) throw new Error('currentTime not updated');

            v.pause();
            if (!v.paused) throw new Error('expected paused=true after pause');

            v.load();
            if (v.currentTime !== 0.0) throw new Error('load did not reset currentTime');

            var expected = 'play,playing,seeking,seeked,timeupdate,seeking,seeked,timeupdate,pause,loadstart';
            if (events.join(',') !== expected) throw new Error('events mismatch: ' + events.join(','));

            var a = document.getElementById('a');
            if (a.videoWidth !== 0 || a.videoHeight !== 0) throw new Error('audio videoWidth/Height should be 0');
            if (v.buffered.length !== 0) throw new Error('expected empty buffered');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.com/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected JS error: {err:?}");
    }

    #[test]
    fn media_source_extensions_and_object_url() {
        let html = r#"<!doctype html><html><body><video id="v"></video></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            if (!MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"')) {
                throw new Error('mp4 should be supported');
            }
            if (MediaSource.isTypeSupported('text/plain')) {
                throw new Error('text/plain must not be supported');
            }
            var ms = new MediaSource();
            if (ms.readyState !== 'open') throw new Error('expected readyState open');

            var unsupportedName = '';
            try {
                ms.addSourceBuffer('application/octet-stream');
            } catch (e) {
                unsupportedName = e.name;
            }
            if (unsupportedName !== 'NotSupportedError') {
                throw new Error('expected NotSupportedError, got ' + unsupportedName);
            }

            var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
            if (ms.sourceBuffers.length !== 1) throw new Error('expected 1 sourceBuffer');
            var chunk = new Uint8Array(65536);
            sb.appendBuffer(chunk);
            if (sb.buffered.length !== 1) throw new Error('expected 1 buffered range');
            if (sb.buffered.start(0) !== 0) throw new Error('expected buffered start 0');
            if (sb.buffered.end(0) <= 0) throw new Error('expected buffered end > 0');

            var url = URL.createObjectURL(ms);
            if (url.indexOf('blob:') !== 0) throw new Error('bad object URL: ' + url);
            var v = document.getElementById('v');
            v.src = url;
            if (v.buffered.length !== 1) throw new Error('video should reflect MediaSource buffered');

            var quotaName = '';
            try {
                sb.appendBuffer(new Uint8Array(16 * 1024 * 1024));
            } catch (e) {
                quotaName = e.name;
            }
            if (quotaName !== 'QuotaExceededError') {
                throw new Error('expected QuotaExceededError, got ' + quotaName);
            }

            ms.endOfStream();
            if (ms.readyState !== 'ended') throw new Error('expected readyState ended');

            URL.revokeObjectURL(url);
            if (v.buffered.length !== 0) throw new Error('revoked object URL should clear buffered');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.com/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected JS error: {err:?}");
    }
}
