//! W3C `MediaStream`, `MediaStreamTrack`, `RTCRtpSender`, and `RTCRtpReceiver`
//! host objects and peer-connection track signaling helpers.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object_with_proto, arg, define_accessor, define_stateless_method, get_prop,
    get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut, js_bool, js_null, js_str,
    js_undef, set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::webrtc::{RtcPeerData, dispatch_peer_event};
use crate::js::webrtc_sdp::{SdpMediaTrack, define_ro_prop, make_event};

#[derive(Debug, Clone, Copy)]
struct TrackProtos {
    media_stream: Handle,
    media_stream_track: Handle,
    rtp_sender: Handle,
    rtp_receiver: Handle,
}

#[derive(Debug, Default)]
struct TrackIdCounter(u64);

fn next_id(vm: &mut Vm, prefix: &str) -> String {
    let val = if let Some(counter) = get_vm_data_mut::<TrackIdCounter>(vm) {
        counter.0 = counter.0.wrapping_add(1).max(1);
        counter.0
    } else {
        set_vm_data(vm, TrackIdCounter(1));
        1
    };
    format!("{prefix}-{val}")
}

/// Backing host data for a W3C `MediaStreamTrack`.
pub(super) struct MediaStreamTrackData {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) label: String,
    pub(super) enabled: bool,
    pub(super) muted: bool,
    pub(super) ready_state: String,
}

impl HostData for MediaStreamTrackData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Backing host data for a W3C `MediaStream`.
pub(super) struct MediaStreamData {
    pub(super) id: String,
    pub(super) tracks: Vec<Handle>,
}

impl HostData for MediaStreamData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.tracks {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Backing host data for a W3C `RTCRtpSender`.
pub(super) struct RtcRtpSenderData {
    pub(super) track: Option<Handle>,
    pub(super) streams: Vec<Handle>,
    pub(super) ssrc: u32,
    pub(super) mid: String,
}

impl HostData for RtcRtpSenderData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(h) = self.track {
            visitor(JsValue::from_handle(h));
        }
        for &h in &self.streams {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Backing host data for a W3C `RTCRtpReceiver`.
pub(super) struct RtcRtpReceiverData {
    pub(super) track: Handle,
}

impl HostData for RtcRtpReceiverData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.track));
    }
}

/// Register `MediaStream`, `MediaStreamTrack`, `RTCRtpSender`, and `RTCRtpReceiver`
/// on `window` and global scope.
pub(crate) fn install_media_stream_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (track_ctor, track_proto) = vm.create_constructor(Box::new(media_stream_track_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, track_proto, "MediaStreamTrack")?;
    install_track_proto(vm, track_proto)?;
    let (stream_ctor, stream_proto) = vm.create_constructor(Box::new(media_stream_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, stream_proto, "MediaStream")?;
    install_stream_proto(vm, stream_proto)?;
    let (sender_ctor, sender_proto) = vm.create_constructor(Box::new(illegal_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, sender_proto, "RTCRtpSender")?;
    install_sender_proto(vm, sender_proto)?;
    let (receiver_ctor, receiver_proto) = vm.create_constructor(Box::new(illegal_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, receiver_proto, "RTCRtpReceiver")?;
    install_receiver_proto(vm, receiver_proto)?;

    set_vm_data(
        vm,
        TrackProtos {
            media_stream: stream_proto,
            media_stream_track: track_proto,
            rtp_sender: sender_proto,
            rtp_receiver: receiver_proto,
        },
    );

    for (name, ctor) in [
        ("MediaStreamTrack", track_ctor),
        ("MediaStream", stream_ctor),
        ("RTCRtpSender", sender_ctor),
        ("RTCRtpReceiver", receiver_ctor),
    ] {
        let val = JsValue::from_handle(ctor);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn illegal_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn install_track_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for (prop, field) in [
        ("id", 0u8),
        ("kind", 1u8),
        ("label", 2u8),
        ("readyState", 3u8),
    ] {
        define_ro_prop(vm, proto, prop, move |vm, t| {
            let s = get_this_data::<MediaStreamTrackData>(vm, t)
                .map(|d| match field {
                    0 => d.id.clone(),
                    1 => d.kind.clone(),
                    2 => d.label.clone(),
                    _ => d.ready_state.clone(),
                })
                .unwrap_or_default();
            js_str(vm, &s)
        })?;
    }
    define_ro_prop(vm, proto, "muted", |vm, t| {
        Ok(js_bool(
            get_this_data::<MediaStreamTrackData>(vm, t).is_some_and(|d| d.muted),
        ))
    })?;
    define_accessor(
        vm,
        proto,
        "enabled",
        Some(Box::new(|vm, t, _| {
            Ok(js_bool(
                get_this_data::<MediaStreamTrackData>(vm, t).is_some_and(|d| d.enabled),
            ))
        })),
        Some(Box::new(|vm, t, args| {
            let enabled = vm.is_truthy(arg(args, 0));
            if let Some(d) = get_this_data_mut::<MediaStreamTrackData>(vm, t) {
                d.enabled = enabled;
            }
            Ok(js_undef())
        })),
    )?;
    define_stateless_method(vm, proto, "stop", track_stop)?;
    define_stateless_method(vm, proto, "clone", track_clone)?;
    Ok(())
}

fn install_stream_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_ro_prop(vm, proto, "id", |vm, t| {
        let s = get_this_data::<MediaStreamData>(vm, t)
            .map(|d| d.id.clone())
            .unwrap_or_default();
        js_str(vm, &s)
    })?;
    define_ro_prop(vm, proto, "active", |vm, t| {
        let active = get_this_data::<MediaStreamData>(vm, t).is_some_and(|d| {
            d.tracks.iter().any(|&th| {
                vm.host_data::<MediaStreamTrackData>(th)
                    .is_some_and(|td| td.ready_state == "live")
            })
        });
        Ok(js_bool(active))
    })?;
    define_stateless_method(vm, proto, "getTracks", stream_get_tracks)?;
    define_stateless_method(vm, proto, "getAudioTracks", stream_get_audio_tracks)?;
    define_stateless_method(vm, proto, "getVideoTracks", stream_get_video_tracks)?;
    define_stateless_method(vm, proto, "addTrack", stream_add_track)?;
    define_stateless_method(vm, proto, "removeTrack", stream_remove_track)?;
    define_stateless_method(vm, proto, "clone", stream_clone)?;
    Ok(())
}

fn install_sender_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_ro_prop(vm, proto, "track", |vm, t| {
        Ok(get_this_data::<RtcRtpSenderData>(vm, t)
            .and_then(|d| d.track)
            .map_or_else(js_null, JsValue::from_handle))
    })
}

fn install_receiver_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_ro_prop(vm, proto, "track", |vm, t| {
        Ok(get_this_data::<RtcRtpReceiverData>(vm, t)
            .map_or_else(js_null, |d| JsValue::from_handle(d.track)))
    })
}

fn alloc_track_obj(vm: &mut Vm, data: MediaStreamTrackData) -> EcmaResult<Handle> {
    let proto = get_vm_data::<TrackProtos>(vm).map(|p| p.media_stream_track);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(data))?;
    Ok(obj)
}

fn alloc_stream_obj(vm: &mut Vm, id: String, tracks: Vec<Handle>) -> EcmaResult<Handle> {
    let proto = get_vm_data::<TrackProtos>(vm).map(|p| p.media_stream);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(MediaStreamData { id, tracks }))?;
    Ok(obj)
}

fn media_stream_track_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut kind = "video".to_owned();
    let mut id = None;
    let mut label = String::new();
    let mut enabled = true;
    let mut muted = false;

    if let Some(init_h) = arg(args, 0).as_handle() {
        if let Ok(v) = get_prop(vm, init_h, "kind")
            && !v.is_nullish()
        {
            let k = vm.format_value(v);
            if matches!(k.as_str(), "audio" | "video") {
                kind = k;
            }
        }
        if let Ok(v) = get_prop(vm, init_h, "id")
            && !v.is_nullish()
        {
            let s = vm.format_value(v);
            if !s.is_empty() {
                id = Some(s);
            }
        }
        if let Ok(v) = get_prop(vm, init_h, "label")
            && !v.is_nullish()
        {
            label = vm.format_value(v);
        }
        if let Ok(v) = get_prop(vm, init_h, "enabled")
            && !v.is_undefined()
        {
            enabled = vm.is_truthy(v);
        }
        if let Ok(v) = get_prop(vm, init_h, "muted")
            && !v.is_undefined()
        {
            muted = vm.is_truthy(v);
        }
    }
    let track_id = id.unwrap_or_else(|| next_id(vm, "track"));
    let obj = alloc_track_obj(
        vm,
        MediaStreamTrackData {
            id: track_id,
            kind,
            label,
            enabled,
            muted,
            ready_state: "live".to_owned(),
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn track_stop(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(d) = get_this_data_mut::<MediaStreamTrackData>(vm, this) {
        d.ready_state = "ended".to_owned();
    }
    Ok(js_undef())
}

fn track_clone(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(cloned) = get_this_data::<MediaStreamTrackData>(vm, this).map(|d| {
        (
            d.kind.clone(),
            d.label.clone(),
            d.enabled,
            d.muted,
            d.ready_state.clone(),
        )
    }) else {
        return Err(type_error("Invalid MediaStreamTrack receiver"));
    };
    let id = next_id(vm, "track");
    let obj = alloc_track_obj(
        vm,
        MediaStreamTrackData {
            id,
            kind: cloned.0,
            label: cloned.1,
            enabled: cloned.2,
            muted: cloned.3,
            ready_state: cloned.4,
        },
    )?;
    Ok(JsValue::from_handle(obj))
}

fn media_stream_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut tracks = Vec::new();
    if let Some(arg_h) = arg(args, 0).as_handle() {
        if let Some(src_stream) = vm.host_data::<MediaStreamData>(arg_h) {
            tracks = src_stream.tracks.clone();
        } else if let Ok(len_v) = get_prop(vm, arg_h, "length") {
            let n = vm.to_number(len_v);
            if n.is_finite() && n > 0.0 {
                let len = (n as usize).min(128);
                for idx in 0..len {
                    if let Ok(item) = get_prop(vm, arg_h, &idx.to_string())
                        && let Some(th) = item.as_handle()
                        && vm.host_data::<MediaStreamTrackData>(th).is_some()
                        && !tracks.contains(&th)
                    {
                        tracks.push(th);
                    }
                }
            }
        }
    }
    let id = next_id(vm, "stream");
    let obj = alloc_stream_obj(vm, id, tracks)?;
    Ok(JsValue::from_handle(obj))
}

fn stream_tracks_filtered(
    vm: &mut Vm,
    this: JsValue,
    kind_filter: Option<&str>,
) -> EcmaResult<JsValue> {
    let vals: Vec<JsValue> = get_this_data::<MediaStreamData>(vm, this)
        .map(|d| {
            d.tracks
                .iter()
                .copied()
                .filter(|&th| match kind_filter {
                    None => true,
                    Some(k) => vm
                        .host_data::<MediaStreamTrackData>(th)
                        .is_some_and(|td| td.kind == k),
                })
                .map(JsValue::from_handle)
                .collect()
        })
        .unwrap_or_default();
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn stream_get_tracks(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    stream_tracks_filtered(vm, this, None)
}
fn stream_get_audio_tracks(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    stream_tracks_filtered(vm, this, Some("audio"))
}
fn stream_get_video_tracks(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    stream_tracks_filtered(vm, this, Some("video"))
}

fn stream_add_track(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(track_h) = arg(args, 0).as_handle() else {
        return Err(type_error("addTrack requires a MediaStreamTrack"));
    };
    if vm.host_data::<MediaStreamTrackData>(track_h).is_none() {
        return Err(type_error("addTrack requires a MediaStreamTrack"));
    }
    if let Some(d) = get_this_data_mut::<MediaStreamData>(vm, this)
        && !d.tracks.contains(&track_h)
    {
        d.tracks.push(track_h);
    }
    Ok(js_undef())
}

fn stream_remove_track(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(track_h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    if let Some(d) = get_this_data_mut::<MediaStreamData>(vm, this) {
        d.tracks.retain(|&th| th != track_h);
    }
    Ok(js_undef())
}

fn stream_clone(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(src_tracks) = get_this_data::<MediaStreamData>(vm, this).map(|d| d.tracks.clone())
    else {
        return Err(type_error("Invalid MediaStream receiver"));
    };
    let mut cloned_tracks = Vec::with_capacity(src_tracks.len());
    for th in src_tracks {
        let Some(data) = vm.host_data::<MediaStreamTrackData>(th).map(|d| {
            (
                d.kind.clone(),
                d.label.clone(),
                d.enabled,
                d.muted,
                d.ready_state.clone(),
            )
        }) else {
            continue;
        };
        let tid = next_id(vm, "track");
        let new_th = alloc_track_obj(
            vm,
            MediaStreamTrackData {
                id: tid,
                kind: data.0,
                label: data.1,
                enabled: data.2,
                muted: data.3,
                ready_state: data.4,
            },
        )?;
        cloned_tracks.push(new_th);
    }
    let sid = next_id(vm, "stream");
    Ok(JsValue::from_handle(alloc_stream_obj(
        vm,
        sid,
        cloned_tracks,
    )?))
}

pub(super) fn pc_add_track(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let Some(track_h) = arg(args, 0).as_handle() else {
        return Err(type_error("addTrack requires a MediaStreamTrack"));
    };
    if vm.host_data::<MediaStreamTrackData>(track_h).is_none() {
        return Err(type_error("addTrack requires a MediaStreamTrack"));
    }
    let mut streams = Vec::new();
    for a in args.iter().skip(1) {
        if let Some(sh) = a.as_handle()
            && vm.host_data::<MediaStreamData>(sh).is_some()
        {
            streams.push(sh);
        }
    }
    let (ssrc, mid) = {
        let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) else {
            return Err(type_error("Invalid RTCPeerConnection receiver"));
        };
        if p.signaling_state == "closed" {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "RTCPeerConnection is closed",
            ));
        }
        let ssrc = p.next_ssrc;
        p.next_ssrc = p.next_ssrc.wrapping_add(1).max(1);
        let mid = p.next_track_mid.to_string();
        p.next_track_mid += 1;
        (ssrc, mid)
    };
    let proto = get_vm_data::<TrackProtos>(vm).map(|p| p.rtp_sender);
    let sender_h = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(
        sender_h,
        Box::new(RtcRtpSenderData {
            track: Some(track_h),
            streams,
            ssrc,
            mid,
        }),
    )?;
    if let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) {
        p.senders.push(sender_h);
    }
    Ok(JsValue::from_handle(sender_h))
}

pub(super) fn pc_remove_track(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let Some(sender_h) = arg(args, 0).as_handle() else {
        return Ok(js_undef());
    };
    if let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) {
        if p.signaling_state == "closed" {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "RTCPeerConnection is closed",
            ));
        }
        if p.senders.contains(&sender_h)
            && let Some(s) = vm.host_data_mut::<RtcRtpSenderData>(sender_h)
        {
            s.track = None;
        }
    }
    Ok(js_undef())
}

pub(super) fn pc_get_senders(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals: Vec<JsValue> = get_this_data::<RtcPeerData>(vm, this)
        .map(|p| {
            p.senders
                .iter()
                .copied()
                .map(JsValue::from_handle)
                .collect()
        })
        .unwrap_or_default();
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

pub(super) fn pc_get_receivers(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let vals: Vec<JsValue> = get_this_data::<RtcPeerData>(vm, this)
        .map(|p| {
            p.receivers
                .iter()
                .copied()
                .map(JsValue::from_handle)
                .collect()
        })
        .unwrap_or_default();
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

/// Snapshot attached local senders into SDP `m=audio`/`m=video` descriptors.
pub(super) fn collect_local_sdp_tracks(vm: &Vm, peer_h: Handle) -> Vec<SdpMediaTrack> {
    let Some(peer) = vm.host_data::<RtcPeerData>(peer_h) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &sender_h in &peer.senders {
        let Some(sender) = vm.host_data::<RtcRtpSenderData>(sender_h) else {
            continue;
        };
        let Some(track_h) = sender.track else {
            continue;
        };
        let Some(track) = vm.host_data::<MediaStreamTrackData>(track_h) else {
            continue;
        };
        let msid = sender
            .streams
            .first()
            .and_then(|&sh| vm.host_data::<MediaStreamData>(sh))
            .map(|s| format!("{} {}", s.id, track.id));
        out.push(SdpMediaTrack {
            kind: track.kind.clone(),
            mid: sender.mid.clone(),
            ssrc: sender.ssrc,
            msid,
            direction: "sendrecv".to_owned(),
        });
    }
    out
}

/// Deliver remote `track` events for all active senders on `src_h` to `dst_h`.
pub(super) fn deliver_remote_tracks(vm: &mut Vm, src_h: Handle, dst_h: Handle) -> EcmaResult<()> {
    let sender_handles = vm
        .host_data::<RtcPeerData>(src_h)
        .map(|p| p.senders.clone())
        .unwrap_or_default();
    let mut remote_streams: HashMap<String, Handle> = HashMap::new();

    for sender_h in sender_handles {
        let Some((track_h, src_stream_ids)) =
            vm.host_data::<RtcRtpSenderData>(sender_h).and_then(|s| {
                s.track.map(|th| {
                    let sids: Vec<String> = s
                        .streams
                        .iter()
                        .filter_map(|&sh| vm.host_data::<MediaStreamData>(sh).map(|m| m.id.clone()))
                        .collect();
                    (th, sids)
                })
            })
        else {
            continue;
        };
        let Some((kind, label, enabled, muted, ready_state)) =
            vm.host_data::<MediaStreamTrackData>(track_h).map(|t| {
                (
                    t.kind.clone(),
                    t.label.clone(),
                    t.enabled,
                    t.muted,
                    t.ready_state.clone(),
                )
            })
        else {
            continue;
        };
        let remote_tid = next_id(vm, "rtrack");
        let remote_track_h = alloc_track_obj(
            vm,
            MediaStreamTrackData {
                id: remote_tid,
                kind,
                label,
                enabled,
                muted,
                ready_state,
            },
        )?;
        let mut ev_streams = Vec::with_capacity(src_stream_ids.len());
        for src_sid in src_stream_ids {
            let rstream_h = if let Some(&existing) = remote_streams.get(&src_sid) {
                existing
            } else {
                let h = alloc_stream_obj(vm, src_sid.clone(), Vec::new())?;
                remote_streams.insert(src_sid, h);
                h
            };
            if let Some(sd) = vm.host_data_mut::<MediaStreamData>(rstream_h) {
                sd.tracks.push(remote_track_h);
            }
            ev_streams.push(JsValue::from_handle(rstream_h));
        }

        let recv_proto = get_vm_data::<TrackProtos>(vm).map(|p| p.rtp_receiver);
        let receiver_h = alloc_object_with_proto(vm, recv_proto)?;
        vm.set_host_data(
            receiver_h,
            Box::new(RtcRtpReceiverData {
                track: remote_track_h,
            }),
        )?;
        if let Some(dst_p) = vm.host_data_mut::<RtcPeerData>(dst_h) {
            dst_p.receivers.push(receiver_h);
        }

        let streams_arr = alloc_array(vm, ev_streams)?;
        let ev = make_event(vm, "track", dst_h)?;
        set_prop(vm, ev, "track", JsValue::from_handle(remote_track_h))?;
        set_prop(vm, ev, "streams", JsValue::from_handle(streams_arr))?;
        set_prop(vm, ev, "receiver", JsValue::from_handle(receiver_h))?;
        dispatch_peer_event(vm, dst_h, "track", ev)?;
    }
    Ok(())
}
