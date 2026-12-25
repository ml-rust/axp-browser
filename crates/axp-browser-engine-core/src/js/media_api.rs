//! In-page `<video>` / `<audio>` `HTMLMediaElement` bindings and `MediaStore` for `ecmar`.

use axp_browser_ipc::WireCredentialsMode;
use ecmar::{EcmaResult, Handle, JsValue, Vm};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::js::autoplay::{AutoplayDecision, check_and_record_autoplay};
use crate::js::dom_bridge::{JsPendingFetch, check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_bool, arg_f64, arg_str, define_accessor, define_method, get_prop, get_vm_data,
    get_vm_data_mut, js_bool, js_null, js_num, js_str, js_undef, make_dom_exception_obj,
    make_rejected_promise, make_resolved_promise, set_prop, set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::media_mse::{MediaSourceState, MseAppendedChunk};
use crate::js::media_ranges::{
    INITIAL_RANGE_BYTES, build_time_ranges_object, estimate_seek_range, is_http_media_url,
};
#[cfg(test)]
use crate::js::media_ranges::{advance_media_playback, ingest_media_range_response};

const MIN_PLAYBACK_RATE: f64 = 0.25;
const MAX_PLAYBACK_RATE: f64 = 4.0;
const NETWORK_EMPTY: u32 = 0;
const NETWORK_IDLE: u32 = 1;
const HAVE_NOTHING: u32 = 0;
const HAVE_METADATA: u32 = 1;
const HAVE_CURRENT_DATA: u32 = 2;
const HAVE_ENOUGH_DATA: u32 = 4;
const MAX_PENDING_MEDIA_FETCHES: usize = 16;

/// Per-element state for `<video>` and `<audio>` nodes.
#[derive(Debug, Clone)]
pub(crate) struct MediaElementState {
    pub(crate) doc_id: Option<u32>,
    pub(crate) generation: u32,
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
    pub(crate) buffered_bytes: Vec<(u64, u64)>,
    pub(crate) total_bytes: Option<u64>,
    pub(crate) metadata_loaded: bool,
}

impl Default for MediaElementState {
    fn default() -> Self {
        Self {
            doc_id: None,
            generation: 0,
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
            buffered_bytes: Vec::new(),
            total_bytes: None,
            metadata_loaded: false,
        }
    }
}

/// Realm-scoped storage for `HTMLMediaElement` states and `MediaSource` object URLs.
#[derive(Default)]
pub(crate) struct MediaStore {
    pub(crate) elements: HashMap<u32, MediaElementState>,
    pub(crate) object_urls: HashMap<String, Rc<RefCell<MediaSourceState>>>,
    pub(crate) next_url_id: u64,
    pub(crate) mse_chunks: Vec<MseAppendedChunk>,
    pub(crate) mse_chunk_bytes: usize,
}

/// Insert a fresh [`MediaStore`] into `vm`.
pub(crate) fn install_media_store(vm: &mut Vm) {
    set_vm_data(vm, MediaStore::default());
}

/// Return `true` if `tag` is `<video>` or `<audio>` (ASCII case-insensitive).
#[must_use]
pub(crate) fn is_media_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("audio")
}

/// Check whether `mime` is a recognized audio/video MIME type.
#[must_use]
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

/// Attach `HTMLMediaElement` methods and accessors to `obj` for `<video>`/`<audio>`.
pub(crate) fn attach_media_element_api(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_method(vm, obj, "play", Box::new(media_play))?;
    define_method(vm, obj, "pause", Box::new(media_pause))?;
    define_method(vm, obj, "load", Box::new(media_load))?;
    define_method(vm, obj, "canPlayType", Box::new(media_can_play_type))?;
    define_method(vm, obj, "setMediaKeys", Box::new(media_set_media_keys))?;
    attach_media_accessors(vm, obj)
}

fn attach_media_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "src",
        Some(Box::new(media_get_src)),
        Some(Box::new(media_set_src)),
    )?;
    define_accessor(
        vm,
        obj,
        "currentSrc",
        Some(Box::new(media_get_current_src)),
        None,
    )?;
    define_accessor(vm, obj, "paused", Some(Box::new(media_get_paused)), None)?;
    define_accessor(vm, obj, "ended", Some(Box::new(media_get_ended)), None)?;
    define_accessor(
        vm,
        obj,
        "muted",
        Some(Box::new(media_get_muted)),
        Some(Box::new(media_set_muted)),
    )?;
    define_accessor(
        vm,
        obj,
        "volume",
        Some(Box::new(media_get_volume)),
        Some(Box::new(media_set_volume)),
    )?;
    define_accessor(
        vm,
        obj,
        "playbackRate",
        Some(Box::new(media_get_playback_rate)),
        Some(Box::new(media_set_playback_rate)),
    )?;
    define_accessor(
        vm,
        obj,
        "currentTime",
        Some(Box::new(media_get_current_time)),
        Some(Box::new(media_set_current_time)),
    )?;
    define_accessor(
        vm,
        obj,
        "duration",
        Some(Box::new(media_get_duration)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(media_get_ready_state)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "networkState",
        Some(Box::new(media_get_network_state)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "videoWidth",
        Some(Box::new(media_get_video_width)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "videoHeight",
        Some(Box::new(media_get_video_height)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "buffered",
        Some(Box::new(media_get_buffered)),
        None,
    )?;
    attach_media_binding_accessors(vm, obj)
}

fn attach_media_binding_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "mediaKeys",
        Some(Box::new(media_get_media_keys)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "srcObject",
        Some(Box::new(media_get_src_object)),
        Some(Box::new(media_set_src_object)),
    )?;
    Ok(())
}

pub(super) fn ensure_media_state(
    handle: &ElementHandle,
    vm: &mut Vm,
    f: impl FnOnce(&mut MediaElementState),
) -> EcmaResult<()> {
    let dom_meta = with_doc_dom(vm, handle.doc_id, |state| {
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
    let store = get_vm_data_mut::<MediaStore>(vm)
        .ok_or_else(|| type_error("media store not initialized"))?;
    let entry = store.elements.entry(handle.slot).or_insert_with(|| {
        let mut st = MediaElementState {
            doc_id: handle.doc_id,
            generation: handle.generation,
            ..MediaElementState::default()
        };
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
    vm: &mut Vm,
    f: impl FnOnce(&MediaElementState) -> R,
) -> EcmaResult<R> {
    let mut out = None;
    ensure_media_state(handle, vm, |st| {
        out = Some(f(st));
    })?;
    out.ok_or_else(|| type_error("media state missing"))
}

fn media_play(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (muted, src) = read_media_state(&handle, vm, |st| (st.muted, st.current_src.clone()))?;
    let origin = with_bridge(vm, |s| {
        s.base_url
            .as_deref()
            .and_then(|u| url::Url::parse(u).ok())
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    if check_and_record_autoplay(vm, origin, muted, src) == AutoplayDecision::Block {
        let err =
            make_dom_exception_obj(vm, "NotAllowedError", "play() requires user activation.")?;
        return make_rejected_promise(vm, err);
    }
    ensure_media_state(&handle, vm, |st| {
        st.paused = false;
        st.ended = false;
    })?;
    let _ = dispatch_event_on_handle(handle.clone(), "play", vm)?;
    let _ = dispatch_event_on_handle(handle, "playing", vm)?;
    make_resolved_promise(vm, js_undef())
}

fn media_pause(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    ensure_media_state(&handle, vm, |st| {
        st.paused = true;
    })?;
    let _ = dispatch_event_on_handle(handle, "pause", vm)?;
    Ok(js_undef())
}

fn queue_media_range_fetch(vm: &mut Vm, url: &str, start_byte: u64, end_byte: u64) {
    if !is_http_media_url(url) || end_byte < start_byte {
        return;
    }
    let range_val = format!("bytes={start_byte}-{end_byte}");
    let _ = with_bridge(vm, |state| {
        let media_range_count = state
            .pending_fetches
            .iter()
            .filter(|pf| {
                pf.headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("range"))
            })
            .count();
        if media_range_count >= MAX_PENDING_MEDIA_FETCHES {
            return;
        }
        let already_queued = state.pending_fetches.iter().any(|pf| {
            pf.url == url
                && pf.method == "GET"
                && pf
                    .headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("range") && v == &range_val)
        });
        if !already_queued {
            state.pending_fetches.push(JsPendingFetch {
                request_id: crate::js::http_cache::next_fetch_request_id(),
                url: url.to_owned(),
                method: "GET".to_owned(),
                headers: vec![("Range".to_owned(), range_val)],
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                cache_mode: crate::js::FetchCacheMode::Default,
                revalidation_etag: None,
                request_origin: None,
            });
        }
    });
}

fn media_load(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let dom_src = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("src").map(str::to_owned))
    })?;
    let mut range_url = None;
    ensure_media_state(&handle, vm, |st| {
        st.paused = true;
        st.ended = false;
        st.current_time = 0.0;
        st.buffered.clear();
        st.buffered_bytes.clear();
        st.total_bytes = None;
        st.metadata_loaded = false;
        if let Some(src) = dom_src {
            st.current_src.clone_from(&src);
            st.src = src;
        }
        if !st.src.is_empty() {
            st.ready_state = HAVE_METADATA;
            st.network_state = NETWORK_IDLE;
            if is_http_media_url(&st.src) {
                range_url = Some(st.src.clone());
            }
        } else {
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    if let Some(url) = range_url {
        queue_media_range_fetch(vm, &url, 0, INITIAL_RANGE_BYTES - 1);
    }
    let _ = dispatch_event_on_handle(handle, "loadstart", vm)?;
    Ok(js_undef())
}

fn media_can_play_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let mime = arg_str(vm, args, 0);
    js_str(vm, can_play_mime(&mime))
}

fn media_get_src(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = read_media_state(&handle, vm, |st| st.src.clone())?;
    js_str(vm, &src)
}

fn media_set_src(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&src, max_bytes, "media src")?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("src", src.clone());
            state.dom_mutated = true;
        }
    })?;
    let mut range_url = None;
    ensure_media_state(&handle, vm, |st| {
        st.current_src.clone_from(&src);
        st.src = src;
        st.buffered.clear();
        st.buffered_bytes.clear();
        st.total_bytes = None;
        st.metadata_loaded = false;
        if !st.src.is_empty() {
            st.ready_state = HAVE_METADATA;
            st.network_state = NETWORK_IDLE;
            if is_http_media_url(&st.src) {
                range_url = Some(st.src.clone());
            }
        } else {
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    if let Some(url) = range_url {
        queue_media_range_fetch(vm, &url, 0, INITIAL_RANGE_BYTES - 1);
    }
    Ok(js_undef())
}

fn media_get_current_src(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = read_media_state(&handle, vm, |st| st.current_src.clone())?;
    js_str(vm, &src)
}

fn media_get_paused(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(read_media_state(&handle, vm, |st| st.paused)?))
}

fn media_get_ended(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(read_media_state(&handle, vm, |st| st.ended)?))
}

fn media_get_muted(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(read_media_state(&handle, vm, |st| st.muted)?))
}

fn media_set_muted(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let muted = arg_bool(vm, args, 0);
    ensure_media_state(&handle, vm, |st| {
        st.muted = muted;
    })?;
    Ok(js_undef())
}

fn media_get_volume(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(read_media_state(&handle, vm, |st| st.volume)?))
}

fn media_set_volume(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if raw.is_finite() {
        ensure_media_state(&handle, vm, |st| {
            st.volume = raw.clamp(0.0, 1.0);
        })?;
    }
    Ok(js_undef())
}

fn media_get_playback_rate(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(read_media_state(&handle, vm, |st| {
        st.playback_rate
    })?))
}

fn media_set_playback_rate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if raw.is_finite() {
        ensure_media_state(&handle, vm, |st| {
            st.playback_rate = raw.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
        })?;
    }
    Ok(js_undef())
}

fn media_get_current_time(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(read_media_state(&handle, vm, |st| st.current_time)?))
}

fn media_set_current_time(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !raw.is_finite() {
        return Ok(js_undef());
    }
    let effective_duration = resolve_effective_duration(&handle, vm)?;
    let clamped = if effective_duration.is_finite() && effective_duration > 0.0 {
        raw.clamp(0.0, effective_duration)
    } else {
        raw.max(0.0)
    };
    let mut seek_fetch = None;
    ensure_media_state(&handle, vm, |st| {
        st.current_time = clamped;
        if is_http_media_url(&st.src) {
            let (start, end) = estimate_seek_range(st.total_bytes, st.duration, clamped);
            seek_fetch = Some((st.src.clone(), start, end));
        }
    })?;
    if let Some((url, start, end)) = seek_fetch {
        queue_media_range_fetch(vm, &url, start, end);
    }
    let _ = dispatch_event_on_handle(handle.clone(), "seeking", vm)?;
    let _ = dispatch_event_on_handle(handle.clone(), "seeked", vm)?;
    let _ = dispatch_event_on_handle(handle, "timeupdate", vm)?;
    Ok(js_undef())
}

fn resolve_effective_duration(handle: &ElementHandle, vm: &mut Vm) -> EcmaResult<f64> {
    let (src, stored_dur) = read_media_state(handle, vm, |st| (st.src.clone(), st.duration))?;
    if !src.is_empty()
        && let Some(store) = get_vm_data::<MediaStore>(vm)
        && let Some(ms_rc) = store.object_urls.get(&src)
        && let Ok(ms) = ms_rc.try_borrow()
        && ms.duration.is_finite()
    {
        return Ok(ms.duration);
    }
    Ok(stored_dur)
}

fn media_get_duration(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(resolve_effective_duration(&handle, vm)?))
}

fn media_get_ready_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (src, stored_state) = read_media_state(&handle, vm, |st| (st.src.clone(), st.ready_state))?;
    let effective = if !src.is_empty()
        && let Some(store) = get_vm_data::<MediaStore>(vm)
        && let Some(ms_rc) = store.object_urls.get(&src)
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
    Ok(js_num(f64::from(effective)))
}

fn media_get_network_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(read_media_state(&handle, vm, |st| {
        st.network_state
    })?)))
}

fn media_get_video_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(read_media_state(&handle, vm, |st| {
        st.video_width
    })?)))
}

fn media_get_video_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(read_media_state(&handle, vm, |st| {
        st.video_height
    })?)))
}

fn media_get_buffered(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (src, elem_ranges) =
        read_media_state(&handle, vm, |st| (st.src.clone(), st.buffered.clone()))?;
    let ranges = if !src.is_empty()
        && let Some(store) = get_vm_data::<MediaStore>(vm)
        && let Some(ms_rc) = store.object_urls.get(&src)
        && let Ok(ms) = ms_rc.try_borrow()
    {
        ms.combined_buffered()
    } else {
        elem_ranges
    };
    let obj = build_time_ranges_object(ranges, vm)?;
    Ok(JsValue::from_handle(obj))
}

fn media_get_media_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    let val = get_prop(vm, obj, "__axp_media_keys")?;
    if val.is_undefined() {
        Ok(js_null())
    } else {
        Ok(val)
    }
}

fn media_set_media_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let keys = arg(args, 0);
    let stored = if keys.is_nullish() {
        js_null()
    } else if crate::js::web_std::is_media_keys_object(vm, keys) {
        keys
    } else {
        let err = js_str(
            vm,
            "TypeError: setMediaKeys requires a MediaKeys object or null",
        )?;
        return make_rejected_promise(vm, err);
    };
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    set_prop(vm, obj, "__axp_media_keys", stored)?;
    make_resolved_promise(vm, js_undef())
}

fn media_get_src_object(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    let val = get_prop(vm, obj, "__axp_src_object")?;
    if val.is_undefined() {
        Ok(js_null())
    } else {
        Ok(val)
    }
}

fn media_set_src_object(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg(args, 0);
    let stored = if val.is_nullish() {
        js_null()
    } else if val.as_handle().is_some() {
        val
    } else {
        return Err(type_error("srcObject must be an object or null"));
    };
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    set_prop(vm, obj, "__axp_src_object", stored)?;
    let is_set = !stored.is_null();
    ensure_media_state(&handle, vm, |st| {
        if is_set {
            st.ready_state = HAVE_CURRENT_DATA;
            st.network_state = NETWORK_IDLE;
        } else if st.src.is_empty() {
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axp_browser_proto::AutoplayPolicy;

    use super::{get_vm_data, get_vm_data_mut, set_vm_data};
    use crate::dom::parse_html_chunked;
    use crate::js::autoplay::{AutoplayState, monotonic_now_ms};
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
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected JS error: {err:?}");
    }

    #[test]
    fn media_source_extensions_and_object_url() {
        let html = r#"<!doctype html><html><body><video id="v"></video></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            if (!MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"')) throw new Error('mp4 should be supported');
            if (MediaSource.isTypeSupported('text/plain')) throw new Error('text/plain must not be supported');
            var ms = new MediaSource();
            if (ms.readyState !== 'open') throw new Error('expected readyState open');
            var unsupportedName = '';
            try { ms.addSourceBuffer('application/octet-stream'); } catch (e) { unsupportedName = String(e); }
            if (unsupportedName.indexOf('NotSupportedError') === -1) throw new Error('expected NotSupportedError, got ' + unsupportedName);
            var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
            if (ms.sourceBuffers.length !== 1) throw new Error('expected 1 sourceBuffer');
            sb.appendBuffer(new Uint8Array(65536));
            if (sb.buffered.length !== 1) throw new Error('expected 1 buffered range');
            if (sb.buffered.start(0) !== 0) throw new Error('expected buffered start 0');
            if (sb.buffered.end(0) <= 0) throw new Error('expected buffered end > 0');
            var url = URL.createObjectURL(ms);
            if (url.indexOf('blob:') !== 0) throw new Error('bad object URL: ' + url);
            var v = document.getElementById('v');
            v.src = url;
            if (v.buffered.length !== 1) throw new Error('video should reflect MediaSource buffered');
            var quotaName = '';
            try { sb.appendBuffer(new Uint8Array(16 * 1024 * 1024)); } catch (e) { quotaName = String(e); }
            if (quotaName.indexOf('QuotaExceededError') === -1) throw new Error('expected QuotaExceededError, got ' + quotaName);
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.com/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected JS error: {err:?}");
    }

    fn make_video_test_realm() -> (
        std::rc::Rc<std::cell::RefCell<crate::js::dom_bridge::DomBridgeState>>,
        ecmar::Realm,
        u32,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        use ecmar::Realm;

        use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
        use crate::js::ecmar_rt::make_vm_config;

        let html = r#"<!doctype html><html><body><video id="v"></video></body></html>"#;
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default(), None)).unwrap();
        let _window = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        let video_slot = {
            let guard = state.borrow();
            (0..guard.dom.len() as u32)
                .find(|&slot| guard.dom.get(slot).and_then(|n| n.attr("id")) == Some("v"))
                .expect("video node slot")
        };
        (state, realm, video_slot)
    }

    #[test]
    fn http_range_fetch_queuing_and_ready_state_progression() {
        let (state, mut realm, video_slot) = make_video_test_realm();

        let setup_js = r#"
            var v = document.getElementById('v');
            var events = [];
            v.addEventListener('loadedmetadata', function() { events.push('loadedmetadata'); });
            v.addEventListener('canplay', function() { events.push('canplay'); });
            v.addEventListener('canplaythrough', function() { events.push('canplaythrough'); });
            v.addEventListener('timeupdate', function() { events.push('timeupdate'); });
            v.src = 'https://example.com/stream.mp4';
            v.load();
            v.currentTime = 2.0;
        "#;
        realm.eval(setup_js).unwrap();

        {
            let guard = state.borrow();
            assert!(
                guard.pending_fetches.len() >= 2,
                "expected initial and seek range fetches, got {:?}",
                guard.pending_fetches
            );
            assert!(guard.pending_fetches.iter().any(|pf| {
                pf.url == "https://example.com/stream.mp4"
                    && pf
                        .headers
                        .iter()
                        .any(|(k, v)| k == "Range" && v == "bytes=0-65535")
            }));
            assert!(guard.pending_fetches.iter().any(|pf| {
                pf.url == "https://example.com/stream.mp4"
                    && pf
                        .headers
                        .iter()
                        .any(|(k, v)| k == "Range" && v == "bytes=131072-196607")
            }));
        }

        let chunks = [
            (0_u64, vec![0xAA_u8; 4096], "2"),
            (4096_u64, vec![0xBB_u8; 20_000], "3"),
            (24_096_u64, vec![0xCC_u8; 60_000], "4"),
        ];
        for (offset, bytes, expected_state) in chunks {
            super::ingest_media_range_response(
                realm.vm_mut(),
                None,
                video_slot,
                offset,
                Some(131_072),
                &bytes,
            )
            .unwrap();
            let rs = realm.eval("v.readyState").unwrap();
            assert_eq!(realm.format_value(rs), expected_state);
        }

        let buf_len = realm.eval("v.buffered.length").unwrap();
        assert_eq!(realm.format_value(buf_len), "1");
        let buf_end = realm.eval("v.buffered.end(0)").unwrap();
        let buf_end_f64: f64 = realm.format_value(buf_end).parse().unwrap();
        assert!(
            buf_end_f64 >= 1.0,
            "expected buffered end >= 1.0, got {buf_end_f64}"
        );

        let events_val = realm.eval("events.join(',')").unwrap();
        let events_str = realm.format_value(events_val);
        for name in ["loadedmetadata", "canplay", "canplaythrough", "timeupdate"] {
            assert!(events_str.contains(name), "missing {name} in {events_str}");
        }
    }

    #[test]
    fn mse_blob_url_skips_http_range_and_drains_chunks() {
        use crate::js::media_mse::take_mse_appended_chunks;

        let (state, mut realm, _video_slot) = make_video_test_realm();
        let mse_js = r#"
            var v = document.getElementById('v');
            var ms = new MediaSource();
            var sb = ms.addSourceBuffer('audio/wav');
            sb.appendBuffer(new Uint8Array([1, 2, 3, 4]));
            v.src = URL.createObjectURL(ms);
            v.load();
        "#;
        realm.eval(mse_js).unwrap();
        {
            let guard = state.borrow();
            assert!(
                !guard
                    .pending_fetches
                    .iter()
                    .any(|pf| pf.url.starts_with("blob:")),
                "blob: MSE URL must never queue HTTP range fetch"
            );
        }
        let chunks = take_mse_appended_chunks(realm.vm_mut());
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].mime_type, "audio/wav");
        assert_eq!(chunks[0].bytes, vec![1, 2, 3, 4]);
        assert!(take_mse_appended_chunks(realm.vm_mut()).is_empty());
    }

    #[test]
    fn unmuted_play_without_activation_rejects_with_not_allowed_error() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        realm
            .eval(
                r#"
                var v = document.getElementById('v');
                v.src = 'https://example.com/clip.mp4';
                var errName = '';
                v.play().catch(function(e) { errName = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let paused = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(paused), "true");
        let err_name = realm.eval("errName").unwrap();
        assert_eq!(realm.format_value(err_name), "NotAllowedError");
        let notices = get_vm_data::<AutoplayState>(realm.vm_mut())
            .map(|s| s.blocked_notices.len())
            .unwrap_or(0);
        assert_eq!(notices, 1);
    }

    #[test]
    fn muted_play_and_user_activation_respect_policy() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        realm
            .eval(
                r#"
                var v = document.getElementById('v');
                v.muted = true;
                var outcome = '';
                v.play().then(function() { outcome = 'resolved'; }, function(e) { outcome = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome").unwrap();
        assert_eq!(realm.format_value(v), "resolved");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "false");

        set_vm_data(realm.vm_mut(), AutoplayState::new(AutoplayPolicy::BlockAll));
        realm
            .eval(
                r#"
                v.pause();
                var outcome2 = '';
                v.play().then(function() { outcome2 = 'resolved'; }, function(e) { outcome2 = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome2").unwrap();
        assert_eq!(realm.format_value(v), "NotAllowedError");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "true");

        let now = monotonic_now_ms();
        if let Some(ap) = get_vm_data_mut::<AutoplayState>(realm.vm_mut()) {
            ap.record_user_activation(now);
        }
        realm
            .eval(
                r#"
                var outcome3 = '';
                v.play().then(function() { outcome3 = 'resolved'; }, function(e) { outcome3 = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome3").unwrap();
        assert_eq!(realm.format_value(v), "resolved");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "false");
    }

    #[test]
    fn mse_append_wav_header_probes_metadata_and_fires_events() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        let js = r#"
            var v = document.getElementById('v');
            var events = [];
            v.addEventListener('loadedmetadata', function() { events.push('loadedmetadata'); });
            v.addEventListener('canplay', function() { events.push('canplay'); });
            v.addEventListener('timeupdate', function() { events.push('timeupdate'); });
            v.addEventListener('ended', function() { events.push('ended'); });
            var ms = new MediaSource();
            var url = URL.createObjectURL(ms);
            v.src = url;
            var sb = ms.addSourceBuffer('audio/wav');
            // Minimal valid 44-byte WAV header: 2ch, 48000Hz, 16-bit PCM, 2.0s data (384000 bytes).
            var wav = new Uint8Array([
                0x52,0x49,0x46,0x46, 0x24,0xDC,0x05,0x00, 0x57,0x41,0x56,0x45,
                0x66,0x6D,0x74,0x20, 0x10,0x00,0x00,0x00, 0x01,0x00, 0x02,0x00,
                0x80,0xBB,0x00,0x00, 0x00,0xEE,0x02,0x00, 0x04,0x00, 0x10,0x00,
                0x64,0x61,0x74,0x61, 0x00,0xDC,0x05,0x00
            ]);
            sb.appendBuffer(wav);
            v.muted = true;
            v.play();
        "#;
        realm.eval(js).unwrap();
        let dur_v = realm.eval("v.duration").unwrap();
        let dur: f64 = realm.format_value(dur_v).parse().unwrap();
        let end_v = realm.eval("v.buffered.end(0)").unwrap();
        let buf_end: f64 = realm.format_value(end_v).parse().unwrap();
        let ready_v = realm.eval("v.readyState").unwrap();
        let ready = realm.format_value(ready_v);
        let events_v = realm.eval("events.join(',')").unwrap();
        let events = realm.format_value(events_v);
        assert!((dur - 2.0).abs() < 1e-6, "expected duration 2.0, got {dur}");
        assert!(
            (buf_end - 2.0).abs() < 1e-6,
            "expected buffered.end(0) 2.0, got {buf_end}"
        );
        assert_eq!(ready, "4");
        assert!(
            events.contains("loadedmetadata"),
            "missing loadedmetadata in {events}"
        );
        assert!(events.contains("canplay"), "missing canplay in {events}");

        super::advance_media_playback(realm.vm_mut(), 1.25).unwrap();
        let ct_v = realm.eval("v.currentTime").unwrap();
        let ct: f64 = realm.format_value(ct_v).parse().unwrap();
        assert!(
            (ct - 1.25).abs() < 1e-6,
            "expected currentTime 1.25, got {ct}"
        );
        let ended_v = realm.eval("v.ended").unwrap();
        assert_eq!(realm.format_value(ended_v), "false");

        super::advance_media_playback(realm.vm_mut(), 5.0).unwrap();
        let ct_end_v = realm.eval("v.currentTime").unwrap();
        let ct_end: f64 = realm.format_value(ct_end_v).parse().unwrap();
        assert!(
            (ct_end - 2.0).abs() < 1e-6,
            "expected clamped currentTime 2.0, got {ct_end}"
        );
        let ended2_v = realm.eval("v.ended").unwrap();
        assert_eq!(realm.format_value(ended2_v), "true");
        let paused_v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(paused_v), "true");
        let events2_v = realm.eval("events.join(',')").unwrap();
        let events_after = realm.format_value(events2_v);
        assert!(
            events_after.contains("timeupdate"),
            "missing timeupdate in {events_after}"
        );
        assert!(
            events_after.contains("ended"),
            "missing ended in {events_after}"
        );
    }

    #[test]
    fn src_object_stores_stream_and_updates_ready_state() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        let js = r#"
            var v = document.getElementById('v');
            if (v.srcObject !== null) throw new Error('expected initial srcObject null');
            if (v.readyState !== 0) throw new Error('expected initial readyState 0');
            var stream = { id: 'stream-1', active: true };
            v.srcObject = stream;
            if (v.srcObject !== stream) throw new Error('srcObject identity mismatch');
            if (v.readyState !== 2) throw new Error('expected readyState 2, got ' + v.readyState);
            v.srcObject = null;
            if (v.srcObject !== null) throw new Error('expected cleared srcObject null');
            if (v.readyState !== 0) throw new Error('expected cleared readyState 0');
        "#;
        realm.eval(js).unwrap();
    }
}
