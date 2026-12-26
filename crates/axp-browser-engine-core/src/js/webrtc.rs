//! W3C WebRTC JS API (`RTCPeerConnection` and `RTCDataChannel`) with bounded
//! in-realm peer pairing backed by RFC 4566 SDP helpers in [`super::webrtc_sdp`].

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_opt_str, arg_str, define_accessor, define_method, define_stateless_method, get_prop,
    get_this_data, get_this_data_mut, get_vm_data, js_null, js_str, js_undef,
    make_resolved_promise, pin_internal_gc_root, set_prop, set_vm_data, throw_dom_exception,
    type_error,
};
use crate::js::webrtc_dc::{
    build_data_channel, close_channel_handle, data_channel_ctor, install_data_channel_proto,
    link_and_open_channel_pair, pair_queued_channels,
};
use crate::js::webrtc_sdp::{
    MAX_DATA_CHANNELS_PER_PEER, MAX_ICE_CANDIDATES_PER_PEER, MAX_LABEL_BYTES, MAX_PEER_CONNECTIONS,
    RtcHandlers, RtcProtos, build_ice_candidate, build_session_desc, define_ro_prop,
    generate_fingerprint, generate_host_candidate, generate_ice_pwd, generate_ice_ufrag,
    generate_sdp_with_tracks, ice_candidate_ctor, ice_candidate_to_json, make_event,
    make_session_id, parse_sdp, read_ice_candidate_init, read_sdp_init, reject_dom,
    session_desc_ctor, session_desc_to_json, validate_ice_candidate,
};
use crate::js::webrtc_tracks::{
    collect_local_sdp_tracks, deliver_remote_tracks, pc_add_track, pc_get_receivers,
    pc_get_senders, pc_remove_track,
};

#[derive(Debug, Clone, Copy)]
struct RtcRegistryRoot(Handle);

pub(super) struct RtcRegistry {
    next_peer_id: u64,
    next_channel_uid: u64,
    next_port: u16,
    peers: HashMap<u64, Handle>,
    pub(super) channels: HashMap<u64, Handle>,
    offer_index: HashMap<String, u64>,
    answer_index: HashMap<String, u64>,
}

impl RtcRegistry {
    fn new() -> Self {
        Self {
            next_peer_id: 1,
            next_channel_uid: 1,
            next_port: 49_152,
            peers: HashMap::new(),
            channels: HashMap::new(),
            offer_index: HashMap::new(),
            answer_index: HashMap::new(),
        }
    }

    fn alloc_peer_id(&mut self) -> u64 {
        let id = self.next_peer_id;
        self.next_peer_id = self.next_peer_id.wrapping_add(1).max(1);
        id
    }

    pub(super) fn alloc_channel_uid(&mut self) -> u64 {
        let uid = self.next_channel_uid;
        self.next_channel_uid = self.next_channel_uid.wrapping_add(1).max(1);
        uid
    }

    fn alloc_port(&mut self) -> u16 {
        let port = self.next_port;
        self.next_port = if port >= 65_000 { 49_152 } else { port + 1 };
        port
    }

    fn remove_peer_indexes(&mut self, peer_id: u64) {
        self.offer_index.retain(|_, v| *v != peer_id);
        self.answer_index.retain(|_, v| *v != peer_id);
    }
}

impl HostData for RtcRegistry {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.peers.values() {
            visitor(JsValue::from_handle(h));
        }
        for &h in self.channels.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

pub(super) struct RtcPeerData {
    id: u64,
    session_id: String,
    ice_ufrag: String,
    ice_pwd: String,
    fingerprint: String,
    local_desc: Option<(String, String)>,
    remote_desc: Option<(String, String)>,
    remote_session_id: Option<String>,
    paired_peer_id: Option<u64>,
    pub(super) signaling_state: String,
    ice_connection_state: String,
    connection_state: String,
    ice_gathering_state: String,
    ice_candidates: Vec<(String, Option<String>, Option<i64>)>,
    pub(super) local_channel_uids: Vec<u64>,
    pub(super) remote_channel_uids: Vec<u64>,
    pub(super) senders: Vec<Handle>,
    pub(super) receivers: Vec<Handle>,
    pub(super) next_ssrc: u32,
    pub(super) next_track_mid: usize,
    next_channel_id: u16,
    handlers: RtcHandlers,
}

impl HostData for RtcPeerData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        self.handlers.trace(visitor);
        for &h in &self.senders {
            visitor(JsValue::from_handle(h));
        }
        for &h in &self.receivers {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn ensure_registry(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<RtcRegistryRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(RtcRegistry::new()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, RtcRegistryRoot(holder));
    Ok(holder)
}

pub(super) fn registry_mut(vm: &mut Vm) -> EcmaResult<&mut RtcRegistry> {
    let root = ensure_registry(vm)?;
    vm.host_data_mut::<RtcRegistry>(root)
        .ok_or_else(|| type_error("WebRTC registry not initialized"))
}

fn peer_handle(vm: &Vm, id: u64) -> Option<Handle> {
    let root = get_vm_data::<RtcRegistryRoot>(vm)?;
    vm.host_data::<RtcRegistry>(root.0)?.peers.get(&id).copied()
}

pub(super) fn channel_handle(vm: &Vm, uid: u64) -> Option<Handle> {
    let root = get_vm_data::<RtcRegistryRoot>(vm)?;
    vm.host_data::<RtcRegistry>(root.0)?
        .channels
        .get(&uid)
        .copied()
}

fn is_peer_closed(vm: &Vm, peer_h: Handle) -> bool {
    vm.host_data::<RtcPeerData>(peer_h)
        .is_some_and(|p| p.signaling_state == "closed")
}

pub(super) fn dispatch_peer_event(
    vm: &mut Vm,
    peer_h: Handle,
    event_type: &str,
    ev: Handle,
) -> EcmaResult<()> {
    let cbs = vm
        .host_data::<RtcPeerData>(peer_h)
        .map(|p| p.handlers.snapshot(event_type))
        .unwrap_or_default();
    let (this_v, ev_v) = (JsValue::from_handle(peer_h), JsValue::from_handle(ev));
    for cb in cbs {
        let _ = vm.call_value(cb, this_v, &[ev_v])?;
    }
    Ok(())
}

fn emit_peer_event(vm: &mut Vm, peer_h: Handle, event_type: &str) -> EcmaResult<()> {
    let ev = make_event(vm, event_type, peer_h)?;
    dispatch_peer_event(vm, peer_h, event_type, ev)
}

/// Register `RTCSessionDescription`, `RTCIceCandidate`, `RTCDataChannel`,
/// and `RTCPeerConnection` on `window` and global scope.
pub(crate) fn install_webrtc_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_registry(vm)?;
    let (sd_ctor, sd_proto) = vm.create_constructor(Box::new(session_desc_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, sd_proto, "RTCSessionDescription")?;
    define_method(vm, sd_proto, "toJSON", Box::new(session_desc_to_json))?;
    let (ic_ctor, ic_proto) = vm.create_constructor(Box::new(ice_candidate_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, ic_proto, "RTCIceCandidate")?;
    define_method(vm, ic_proto, "toJSON", Box::new(ice_candidate_to_json))?;
    let (dc_ctor, dc_proto) = vm.create_constructor(Box::new(data_channel_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, dc_proto, "RTCDataChannel")?;
    install_data_channel_proto(vm, dc_proto)?;
    let (pc_ctor, pc_proto) = vm.create_constructor(Box::new(peer_connection_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, pc_proto, "RTCPeerConnection")?;
    install_peer_connection_proto(vm, pc_proto)?;
    set_vm_data(
        vm,
        RtcProtos {
            session_desc: sd_proto,
            ice_candidate: ic_proto,
            data_channel: dc_proto,
        },
    );
    for (name, ctor) in [
        ("RTCSessionDescription", sd_ctor),
        ("RTCIceCandidate", ic_ctor),
        ("RTCDataChannel", dc_ctor),
        ("RTCPeerConnection", pc_ctor),
    ] {
        let val = JsValue::from_handle(ctor);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn install_peer_connection_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_ro_prop(
        vm,
        proto,
        "localDescription",
        |vm, t| match get_this_data::<RtcPeerData>(vm, t).and_then(|p| p.local_desc.clone()) {
            Some((ty, s)) => build_session_desc(vm, &ty, &s),
            None => Ok(js_null()),
        },
    )?;
    define_ro_prop(
        vm,
        proto,
        "remoteDescription",
        |vm, t| match get_this_data::<RtcPeerData>(vm, t).and_then(|p| p.remote_desc.clone()) {
            Some((ty, s)) => build_session_desc(vm, &ty, &s),
            None => Ok(js_null()),
        },
    )?;
    for (prop, field) in [
        ("signalingState", 0u8),
        ("iceConnectionState", 1u8),
        ("connectionState", 2u8),
        ("iceGatheringState", 3u8),
    ] {
        define_ro_prop(vm, proto, prop, move |vm, t| {
            let s = get_this_data::<RtcPeerData>(vm, t)
                .map(|p| match field {
                    0 => p.signaling_state.clone(),
                    1 => p.ice_connection_state.clone(),
                    2 => p.connection_state.clone(),
                    _ => p.ice_gathering_state.clone(),
                })
                .unwrap_or_else(|| "closed".to_owned());
            js_str(vm, &s)
        })?;
    }
    for prop in [
        "onicecandidate",
        "ondatachannel",
        "ontrack",
        "onconnectionstatechange",
        "onsignalingstatechange",
        "oniceconnectionstatechange",
    ] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, t, _| {
                Ok(get_this_data::<RtcPeerData>(vm, t)
                    .map_or_else(js_null, |p| p.handlers.get_prop_handler(prop)))
            })),
            Some(Box::new(move |vm, t, args| {
                if let Some(p) = get_this_data_mut::<RtcPeerData>(vm, t) {
                    p.handlers.set_prop_handler(prop, arg(args, 0));
                }
                Ok(js_undef())
            })),
        )?;
    }
    define_stateless_method(vm, proto, "createOffer", pc_create_offer)?;
    define_stateless_method(vm, proto, "createAnswer", pc_create_answer)?;
    define_stateless_method(vm, proto, "setLocalDescription", pc_set_local_desc)?;
    define_stateless_method(vm, proto, "setRemoteDescription", pc_set_remote_desc)?;
    define_stateless_method(vm, proto, "addIceCandidate", pc_add_ice_candidate)?;
    define_stateless_method(vm, proto, "createDataChannel", pc_create_data_channel)?;
    define_stateless_method(vm, proto, "addTrack", pc_add_track)?;
    define_stateless_method(vm, proto, "removeTrack", pc_remove_track)?;
    define_stateless_method(vm, proto, "getSenders", pc_get_senders)?;
    define_stateless_method(vm, proto, "getReceivers", pc_get_receivers)?;
    define_stateless_method(vm, proto, "close", pc_close)?;
    define_stateless_method(vm, proto, "addEventListener", pc_add_listener)?;
    define_stateless_method(vm, proto, "removeEventListener", pc_remove_listener)?;
    Ok(())
}

fn peer_connection_ctor(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Err(type_error("RTCPeerConnection requires 'new'"));
    };
    if registry_mut(vm)?.peers.len() >= MAX_PEER_CONNECTIONS {
        return Err(throw_dom_exception(
            vm,
            "QuotaExceededError",
            "Maximum RTCPeerConnection limit reached",
        ));
    }
    let id = registry_mut(vm)?.alloc_peer_id();
    vm.set_host_data(
        obj,
        Box::new(RtcPeerData {
            id,
            session_id: make_session_id(id, 0xA5A5),
            ice_ufrag: generate_ice_ufrag(id),
            ice_pwd: generate_ice_pwd(id),
            fingerprint: generate_fingerprint(id),
            local_desc: None,
            remote_desc: None,
            remote_session_id: None,
            paired_peer_id: None,
            signaling_state: "stable".to_owned(),
            ice_connection_state: "new".to_owned(),
            connection_state: "new".to_owned(),
            ice_gathering_state: "new".to_owned(),
            ice_candidates: Vec::new(),
            local_channel_uids: Vec::new(),
            remote_channel_uids: Vec::new(),
            senders: Vec::new(),
            receivers: Vec::new(),
            next_ssrc: 1000 + (id as u32) * 100,
            next_track_mid: 1,
            next_channel_id: 0,
            handlers: RtcHandlers::default(),
        }),
    )?;
    registry_mut(vm)?.peers.insert(id, obj);
    Ok(JsValue::from_handle(obj))
}

fn pc_create_offer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let Some(peer) = vm.host_data::<RtcPeerData>(peer_h) else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    if peer.signaling_state == "closed" {
        return reject_dom(vm, "InvalidStateError", "RTCPeerConnection is closed");
    }
    let tracks = collect_local_sdp_tracks(vm, peer_h);
    let sdp = generate_sdp_with_tracks(
        &peer.session_id,
        &peer.ice_ufrag,
        &peer.ice_pwd,
        &peer.fingerprint,
        "actpass",
        &tracks,
    );
    let desc = build_session_desc(vm, "offer", &sdp)?;
    make_resolved_promise(vm, desc)
}

fn pc_create_answer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let Some(peer) = vm.host_data::<RtcPeerData>(peer_h) else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    if peer.signaling_state == "closed" {
        return reject_dom(vm, "InvalidStateError", "RTCPeerConnection is closed");
    }
    if !peer.remote_desc.as_ref().is_some_and(|(t, _)| t == "offer") {
        return reject_dom(
            vm,
            "InvalidStateError",
            "Cannot create answer without a remote offer",
        );
    }
    let sid = peer
        .remote_session_id
        .as_deref()
        .unwrap_or(&peer.session_id);
    let tracks = collect_local_sdp_tracks(vm, peer_h);
    let sdp = generate_sdp_with_tracks(
        sid,
        &peer.ice_ufrag,
        &peer.ice_pwd,
        &peer.fingerprint,
        "active",
        &tracks,
    );
    let desc = build_session_desc(vm, "answer", &sdp)?;
    make_resolved_promise(vm, desc)
}

fn pc_set_local_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    pc_set_desc(vm, this, args, true)
}
fn pc_set_remote_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    pc_set_desc(vm, this, args, false)
}

fn pc_set_desc(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    is_local: bool,
) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    if is_peer_closed(vm, peer_h) {
        return reject_dom(vm, "InvalidStateError", "RTCPeerConnection is closed");
    }
    let (sdp_type, sdp) = match read_sdp_init(vm, arg(args, 0)) {
        Ok(pair) => pair,
        Err(msg) => return reject_dom(vm, "InvalidAccessError", msg),
    };
    let parsed = match parse_sdp(&sdp) {
        Ok(p) => p,
        Err(msg) => return reject_dom(vm, "InvalidAccessError", msg),
    };
    let peer_id = {
        let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) else {
            return Err(type_error("Invalid RTCPeerConnection receiver"));
        };
        let next_sig = match sdp_type.as_str() {
            "offer" if is_local => Some("have-local-offer"),
            "offer" => Some("have-remote-offer"),
            "answer" => Some("stable"),
            _ => None,
        };
        if let Some(s) = next_sig {
            p.signaling_state = s.to_owned();
        }
        if is_local {
            p.local_desc = Some((sdp_type.clone(), sdp));
            p.session_id = parsed.session_id.clone();
            p.ice_gathering_state = "complete".to_owned();
        } else {
            p.remote_desc = Some((sdp_type.clone(), sdp));
            p.remote_session_id = Some(parsed.session_id.clone());
        }
        p.id
    };
    if is_local {
        let reg = registry_mut(vm)?;
        if sdp_type == "offer" {
            reg.offer_index.insert(parsed.session_id.clone(), peer_id);
        } else if sdp_type == "answer" {
            reg.answer_index.insert(parsed.session_id.clone(), peer_id);
        }
    }
    emit_peer_event(vm, peer_h, "signalingstatechange")?;
    if is_local {
        let port = registry_mut(vm)?.alloc_port();
        let cand_str = generate_host_candidate(&parsed.ice_ufrag, 1, port);
        let cand = build_ice_candidate(vm, &cand_str, Some(&parsed.mid), Some(0))?;
        let ice_ev = make_event(vm, "icecandidate", peer_h)?;
        set_prop(vm, ice_ev, "candidate", cand)?;
        dispatch_peer_event(vm, peer_h, "icecandidate", ice_ev)?;
        let end_ev = make_event(vm, "icecandidate", peer_h)?;
        set_prop(vm, end_ev, "candidate", js_null())?;
        dispatch_peer_event(vm, peer_h, "icecandidate", end_ev)?;
    } else if sdp_type == "answer" {
        try_pair_peers(vm, peer_id, peer_h, &parsed.session_id)?;
    }
    make_resolved_promise(vm, js_undef())
}

fn try_pair_peers(vm: &mut Vm, offerer_id: u64, offerer_h: Handle, sid: &str) -> EcmaResult<()> {
    let Some(answerer_id) = registry_mut(vm)?
        .answer_index
        .get(sid)
        .copied()
        .filter(|&id| id != offerer_id)
    else {
        return Ok(());
    };
    let Some(answerer_h) = peer_handle(vm, answerer_id) else {
        return Ok(());
    };
    if is_peer_closed(vm, answerer_h) {
        return Ok(());
    }
    for (h, paired) in [(offerer_h, answerer_id), (answerer_h, offerer_id)] {
        if let Some(p) = vm.host_data_mut::<RtcPeerData>(h) {
            p.paired_peer_id = Some(paired);
            p.signaling_state = "stable".to_owned();
            p.ice_connection_state = "connected".to_owned();
            p.connection_state = "connected".to_owned();
        }
    }
    for h in [offerer_h, answerer_h] {
        for ev in [
            "signalingstatechange",
            "iceconnectionstatechange",
            "connectionstatechange",
        ] {
            emit_peer_event(vm, h, ev)?;
        }
    }
    pair_queued_channels(vm, offerer_h, answerer_h)?;
    pair_queued_channels(vm, answerer_h, offerer_h)?;
    deliver_remote_tracks(vm, offerer_h, answerer_h)?;
    deliver_remote_tracks(vm, answerer_h, offerer_h)?;
    Ok(())
}

fn pc_add_ice_candidate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    if is_peer_closed(vm, peer_h) {
        return reject_dom(vm, "InvalidStateError", "RTCPeerConnection is closed");
    }
    let cand_arg = arg(args, 0);
    if cand_arg.is_nullish() {
        return make_resolved_promise(vm, js_undef());
    }
    let (cand, mid, idx) = read_ice_candidate_init(vm, cand_arg)?;
    if let Err(msg) = validate_ice_candidate(&cand, mid.as_deref(), idx) {
        return reject_dom(vm, "InvalidAccessError", msg);
    }
    if let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h)
        && p.ice_candidates.len() < MAX_ICE_CANDIDATES_PER_PEER
    {
        p.ice_candidates.push((cand, mid, idx));
    }
    make_resolved_promise(vm, js_undef())
}

fn pc_create_data_channel(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let label = arg_str(vm, args, 0);
    if label.len() > MAX_LABEL_BYTES {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "RTCDataChannel label too long",
        ));
    }
    let (mut ordered, mut explicit_id) = (true, None);
    if let Some(opts_h) = arg(args, 1).as_handle() {
        if let Ok(v) = get_prop(vm, opts_h, "ordered")
            && !v.is_undefined()
        {
            ordered = vm.is_truthy(v);
        }
        if let Ok(v) = get_prop(vm, opts_h, "id")
            && !v.is_nullish()
        {
            let n = vm.to_number(v);
            if n.is_finite() && (0.0..=f64::from(u16::MAX)).contains(&n) {
                explicit_id = Some(n as u16);
            }
        }
    }
    let (chan_id, paired_peer_id) = {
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
        if p.local_channel_uids.len() >= MAX_DATA_CHANNELS_PER_PEER {
            return Err(throw_dom_exception(
                vm,
                "QuotaExceededError",
                "Too many data channels",
            ));
        }
        let cid = explicit_id.unwrap_or_else(|| {
            let next = p.next_channel_id;
            p.next_channel_id = p.next_channel_id.wrapping_add(2);
            next
        });
        (cid, p.paired_peer_id)
    };
    let (uid, dc_h) = build_data_channel(vm, label.clone(), chan_id, ordered)?;
    if let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) {
        p.local_channel_uids.push(uid);
    }
    if let Some(dst_id) = paired_peer_id
        && let Some(dst_h) = peer_handle(vm, dst_id)
    {
        link_and_open_channel_pair(vm, uid, dc_h, dst_h, label, chan_id, ordered)?;
    }
    Ok(JsValue::from_handle(dc_h))
}

fn pc_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(peer_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCPeerConnection receiver"));
    };
    let (peer_id, paired_id, uids) = {
        let Some(p) = vm.host_data_mut::<RtcPeerData>(peer_h) else {
            return Ok(js_undef());
        };
        if p.signaling_state == "closed" {
            return Ok(js_undef());
        }
        p.signaling_state = "closed".to_owned();
        p.ice_connection_state = "closed".to_owned();
        p.connection_state = "closed".to_owned();
        let mut uids = p.local_channel_uids.clone();
        uids.extend_from_slice(&p.remote_channel_uids);
        (p.id, p.paired_peer_id.take(), uids)
    };
    let reg = registry_mut(vm)?;
    reg.peers.remove(&peer_id);
    reg.remove_peer_indexes(peer_id);
    for uid in uids {
        if let Some(dc_h) = channel_handle(vm, uid) {
            close_channel_handle(vm, dc_h)?;
        }
    }
    for ev in [
        "signalingstatechange",
        "iceconnectionstatechange",
        "connectionstatechange",
    ] {
        emit_peer_event(vm, peer_h, ev)?;
    }
    if let Some(other_id) = paired_id
        && let Some(other_h) = peer_handle(vm, other_id)
    {
        let changed = vm
            .host_data_mut::<RtcPeerData>(other_h)
            .is_some_and(|other| {
                other.paired_peer_id = None;
                if other.signaling_state == "closed" {
                    false
                } else {
                    other.ice_connection_state = "disconnected".to_owned();
                    other.connection_state = "disconnected".to_owned();
                    true
                }
            });
        if changed {
            emit_peer_event(vm, other_h, "iceconnectionstatechange")?;
            emit_peer_event(vm, other_h, "connectionstatechange")?;
        }
    }
    Ok(js_undef())
}

fn pc_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ev = arg_opt_str(vm, args, 0).unwrap_or_default();
    if let Some(p) = get_this_data_mut::<RtcPeerData>(vm, this) {
        p.handlers.add_listener(&ev, arg(args, 1));
    }
    Ok(js_undef())
}

fn pc_remove_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ev = arg_opt_str(vm, args, 0).unwrap_or_default();
    if let Some(p) = get_this_data_mut::<RtcPeerData>(vm, this) {
        p.handlers.remove_listener(&ev, arg(args, 1));
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::ecmar_rt::alloc_object;
    use ecmar::Realm;

    fn setup_realm() -> Realm {
        let mut realm = Realm::new().unwrap();
        let window = alloc_object(realm.vm_mut()).unwrap();
        realm
            .vm_mut()
            .set_global("window", JsValue::from_handle(window));
        install_webrtc_api(realm.vm_mut(), window).unwrap();
        crate::js::webrtc_tracks::install_media_stream_api(realm.vm_mut(), window).unwrap();
        realm
    }

    #[test]
    fn pairs_two_peers_and_routes_bidirectional_messages() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var rtcOut = "";
                const log = [];
                const pc1 = new RTCPeerConnection();
                const pc2 = new RTCPeerConnection();
                const dc1 = pc1.createDataChannel("chat", { ordered: true });
                let dc2 = null;
                const candidates = [];

                pc1.onicecandidate = (e) => { if (e.candidate) candidates.push(e.candidate); };
                pc2.ondatachannel = (e) => {
                    dc2 = e.channel;
                    dc2.onmessage = (m) => {
                        log.push("pc2:" + m.data);
                        dc2.send("pong");
                    };
                };
                dc1.onopen = () => log.push("dc1:open");
                dc1.onmessage = (m) => {
                    if (m.data instanceof ArrayBuffer) {
                        log.push("pc1:bin:" + new Uint8Array(m.data).join(","));
                    } else {
                        log.push("pc1:" + m.data);
                    }
                };

                (async () => {
                    try {
                        const offer = await pc1.createOffer();
                        await pc1.setLocalDescription(offer);
                        await pc2.setRemoteDescription(offer);
                        const answer = await pc2.createAnswer();
                        await pc2.setLocalDescription(answer);
                        await pc1.setRemoteDescription(answer);
                        if (candidates.length > 0) {
                            await pc2.addIceCandidate(new RTCIceCandidate(candidates[0].toJSON()));
                        }
                        dc1.send("ping");
                        dc2.send(new Uint8Array([7, 8, 9]));
                        const states = [
                            pc1.signalingState, pc1.connectionState, pc1.iceConnectionState,
                            pc2.signalingState, pc2.connectionState, dc1.readyState, dc2.readyState,
                            offer.toJSON().type,
                        ].join("|");
                        pc1.close();
                        rtcOut = states + "::" + pc1.connectionState + "::" + dc1.readyState + "::" + dc2.readyState + "::" + log.join(";");
                    } catch (e) {
                        rtcOut = "ERR:" + e.name + ":" + e.message;
                    }
                })();
                "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let val = realm.eval("rtcOut").unwrap();
        let out = realm.format_value(val);
        assert!(
            out.contains("stable|connected|connected|stable|connected|open|open|offer"),
            "{out}"
        );
        assert!(out.contains("::closed::closed::closed::"), "{out}");
        assert!(out.contains("dc1:open"), "{out}");
        assert!(out.contains("pc2:ping"), "{out}");
        assert!(out.contains("pc1:pong"), "{out}");
        assert!(out.contains("pc1:bin:7,8,9"), "{out}");
    }

    #[test]
    fn add_track_emits_video_sdp_and_fires_remote_ontrack() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var trackOut = "";
                const pc1 = new RTCPeerConnection();
                const pc2 = new RTCPeerConnection();
                const vTrack = new MediaStreamTrack({ kind: "video", label: "cam" });
                const aTrack = new MediaStreamTrack({ kind: "audio", label: "mic" });
                const stream = new MediaStream([vTrack, aTrack]);
                const senderV = pc1.addTrack(vTrack, stream);
                const senderA = pc1.addTrack(aTrack, stream);
                const received = [];
                pc2.ontrack = (e) => {
                    received.push(e.track.kind + ":" + e.track.label + ":" + e.streams.length + ":" + (e.receiver.track === e.track) + ":" + e.streams[0].getTracks().length);
                };
                (async () => {
                    const offer = await pc1.createOffer();
                    await pc1.setLocalDescription(offer);
                    await pc2.setRemoteDescription(offer);
                    const answer = await pc2.createAnswer();
                    await pc2.setLocalDescription(answer);
                    await pc1.setRemoteDescription(answer);
                    const hasVideo = offer.sdp.includes("m=video");
                    const hasAudio = offer.sdp.includes("m=audio");
                    const sendersCount = pc1.getSenders().length;
                    const receiversCount = pc2.getReceivers().length;
                    const activeBeforeStop = stream.active;
                    vTrack.stop();
                    aTrack.stop();
                    const activeAfterStop = stream.active;
                    const cloned = vTrack.clone();
                    pc1.removeTrack(senderV);
                    trackOut = [
                        hasVideo, hasAudio, sendersCount, receiversCount,
                        senderA.track === aTrack, senderV.track === null,
                        activeBeforeStop, activeAfterStop, cloned.kind,
                        received.join("|"),
                    ].join(",");
                })();
                "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let val = realm.eval("trackOut").unwrap();
        assert_eq!(
            realm.format_value(val),
            "true,true,2,2,true,true,true,false,video,video:cam:1:true:1|audio:mic:1:true:2"
        );
    }

    #[test]
    fn rejects_invalid_sdp_and_closed_operations() {
        let mut realm = setup_realm();
        realm
            .eval(
                r#"
                var rtcErrOut = "";
                (async () => {
                    const pc = new RTCPeerConnection();
                    let badSdpErr = "";
                    try { await pc.setRemoteDescription({ type: "offer", sdp: "garbage" }); } catch (e) { badSdpErr = e.name; }
                    let badCandErr = "";
                    try { await pc.addIceCandidate({ candidate: "candidate:1 1 udp 1 127.0.0.1 9 typ host" }); } catch (e) { badCandErr = e.name; }
                    pc.close();
                    let closedOfferErr = "";
                    try { await pc.createOffer(); } catch (e) { closedOfferErr = e.name; }
                    let closedDcErr = "";
                    try { pc.createDataChannel("x"); } catch (e) { closedDcErr = e.name; }
                    rtcErrOut = [badSdpErr, badCandErr, closedOfferErr, closedDcErr].join(",");
                })();
                "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let val = realm.eval("rtcErrOut").unwrap();
        assert_eq!(
            realm.format_value(val),
            "InvalidAccessError,InvalidAccessError,InvalidStateError,InvalidStateError"
        );
    }
}
