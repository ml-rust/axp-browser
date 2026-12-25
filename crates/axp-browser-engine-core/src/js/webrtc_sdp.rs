//! RFC 4566 SDP generation/parsing, ICE helpers, and WebRTC value object constructors.

use std::collections::HashMap;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, define_accessor, define_readonly_prop, get_prop,
    get_vm_data, js_null, js_num, js_str, js_undef, make_dom_exception_obj, make_rejected_promise,
    set_prop, type_error,
};

/// Maximum concurrent active `RTCPeerConnection` instances per realm.
pub(crate) const MAX_PEER_CONNECTIONS: usize = 16;
/// Maximum `RTCDataChannel` instances owned by one peer connection.
pub(crate) const MAX_DATA_CHANNELS_PER_PEER: usize = 64;
/// Maximum serialized message payload accepted by `RTCDataChannel.send` (256 KiB).
pub(crate) const MAX_DATA_CHANNEL_PAYLOAD_BYTES: usize = 256 * 1024;
/// Maximum SDP text length accepted by `setLocalDescription` / `setRemoteDescription`.
pub(crate) const MAX_SDP_BYTES: usize = 64 * 1024;
/// Maximum ICE candidate string length accepted by `addIceCandidate`.
pub(crate) const MAX_ICE_CANDIDATE_BYTES: usize = 4 * 1024;
/// Maximum stored remote ICE candidates per peer connection.
pub(crate) const MAX_ICE_CANDIDATES_PER_PEER: usize = 32;
/// Maximum `RTCDataChannel` label length in bytes.
pub(crate) const MAX_LABEL_BYTES: usize = 1024;
/// Default SCTP port emitted in generated WebRTC DataChannel SDP.
pub(crate) const DEFAULT_SCTP_PORT: u16 = 5000;

/// Parsed or emitted `m=audio` / `m=video` media section descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SdpMediaTrack {
    /// Media kind: `"audio"` or `"video"`.
    pub(crate) kind: String,
    /// Media identification tag from `a=mid:`.
    pub(crate) mid: String,
    /// RTP SSRC from `a=ssrc:`.
    pub(crate) ssrc: u32,
    /// Optional `a=msid:<stream_id> <track_id>` attribute value.
    pub(crate) msid: Option<String>,
    /// Media direction (`"sendrecv"`, `"recvonly"`, `"sendonly"`, or `"inactive"`).
    pub(crate) direction: String,
}

/// Parsed RFC 4566 WebRTC session description fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedSdp {
    /// Session identifier extracted from the `o=` origin line.
    pub(crate) session_id: String,
    /// ICE username fragment from `a=ice-ufrag:`.
    pub(crate) ice_ufrag: String,
    /// ICE password from `a=ice-pwd:`.
    pub(crate) ice_pwd: String,
    /// DTLS SHA-256 certificate fingerprint from `a=fingerprint:sha-256`.
    pub(crate) fingerprint: String,
    /// SCTP port from `a=sctp-port:` (defaults to [`DEFAULT_SCTP_PORT`] when no `m=application` section is present).
    pub(crate) sctp_port: u16,
    /// Media identification tag from `a=mid:`.
    pub(crate) mid: String,
    /// Whether an `m=application` DataChannel media section was present.
    pub(crate) has_application_media: bool,
    /// Audio and video media track sections parsed from `m=audio` / `m=video` lines.
    pub(crate) media_tracks: Vec<SdpMediaTrack>,
}

/// Deterministic SplitMix64 step used for non-cryptographic in-realm ICE/SDP tokens.
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn gen_token(seed: u64, len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut state = seed;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        let idx = (splitmix64(&mut state) as usize) % ALPHABET.len();
        out.push(char::from(ALPHABET[idx]));
    }
    out
}

/// Generate a deterministic positive decimal session identifier for an `o=` line.
#[must_use]
pub(crate) fn make_session_id(peer_id: u64, salt: u64) -> String {
    let mut state = peer_id.wrapping_mul(0x517C_C1B7_2722_0A95) ^ salt;
    let raw = splitmix64(&mut state) & 0x7FFF_FFFF_FFFF_FFFF;
    let val = if raw == 0 { peer_id.max(1) } else { raw };
    val.to_string()
}

/// Generate an RFC 8445 ICE `ufrag` token.
#[must_use]
pub(crate) fn generate_ice_ufrag(seed: u64) -> String {
    gen_token(seed ^ 0x00A1_B2C3_D4E5_F601, 8)
}

/// Generate an RFC 8445 ICE `pwd` token (at least 22 chars).
#[must_use]
pub(crate) fn generate_ice_pwd(seed: u64) -> String {
    gen_token(seed ^ 0x0011_2233_4455_6677, 24)
}

/// Generate a colon-delimited uppercase SHA-256 DTLS fingerprint string.
#[must_use]
pub(crate) fn generate_fingerprint(seed: u64) -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut state = seed ^ 0x00DE_ADBE_EFCA_FE01;
    let mut out = String::with_capacity(32 * 3 - 1);
    for i in 0..32 {
        if i > 0 {
            out.push(':');
        }
        let byte = (splitmix64(&mut state) & 0xFF) as usize;
        out.push(char::from(HEX[byte >> 4]));
        out.push(char::from(HEX[byte & 0x0F]));
    }
    out
}

/// Generate an RFC 5245/8445 host ICE candidate string for loopback pairing.
#[must_use]
pub(crate) fn generate_host_candidate(ufrag: &str, foundation: u32, port: u16) -> String {
    format!(
        "candidate:{foundation} 1 udp 2122260223 127.0.0.1 {port} typ host generation 0 ufrag {ufrag}"
    )
}

/// Generate an RFC 4566 SDP description for a WebRTC DataChannel peer connection.
#[cfg(test)]
#[must_use]
pub(crate) fn generate_sdp(
    session_id: &str,
    ufrag: &str,
    pwd: &str,
    fingerprint: &str,
    setup_role: &str,
) -> String {
    generate_sdp_with_tracks(session_id, ufrag, pwd, fingerprint, setup_role, &[])
}

/// Generate an RFC 4566 SDP description carrying DataChannel and optional audio/video media sections.
#[must_use]
pub(crate) fn generate_sdp_with_tracks(
    session_id: &str,
    ufrag: &str,
    pwd: &str,
    fingerprint: &str,
    setup_role: &str,
    tracks: &[SdpMediaTrack],
) -> String {
    use std::fmt::Write;

    let mut bundle = String::from("0");
    for track in tracks {
        let _ = write!(bundle, " {}", track.mid);
    }
    let mut sdp = format!(
        "v=0\r\n\
         o=- {session_id} 2 IN IP4 127.0.0.1\r\n\
         s=-\r\n\
         t=0 0\r\n\
         a=group:BUNDLE {bundle}\r\n\
         a=msid-semantic: WMS\r\n\
         m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n\
         c=IN IP4 0.0.0.0\r\n\
         a=ice-ufrag:{ufrag}\r\n\
         a=ice-pwd:{pwd}\r\n\
         a=ice-options:trickle\r\n\
         a=fingerprint:sha-256 {fingerprint}\r\n\
         a=setup:{setup_role}\r\n\
         a=mid:0\r\n\
         a=sctp-port:{DEFAULT_SCTP_PORT}\r\n\
         a=max-message-size:{MAX_DATA_CHANNEL_PAYLOAD_BYTES}\r\n"
    );
    for track in tracks {
        let (pt, rtpmap) = if track.kind == "audio" {
            (111u8, "opus/48000/2")
        } else {
            (96u8, "VP8/90000")
        };
        let direction = if track.direction.is_empty() {
            "sendrecv"
        } else {
            track.direction.as_str()
        };
        let _ = write!(
            sdp,
            "m={kind} 9 UDP/TLS/RTP/SAVPF {pt}\r\n\
             c=IN IP4 0.0.0.0\r\n\
             a=ice-ufrag:{ufrag}\r\n\
             a=ice-pwd:{pwd}\r\n\
             a=ice-options:trickle\r\n\
             a=fingerprint:sha-256 {fingerprint}\r\n\
             a=setup:{setup_role}\r\n\
             a=mid:{mid}\r\n\
             a={direction}\r\n\
             a=rtpmap:{pt} {rtpmap}\r\n",
            kind = track.kind,
            mid = track.mid,
        );
        if let Some(msid) = track.msid.as_deref() {
            let _ = write!(sdp, "a=msid:{msid}\r\n");
        }
        if track.ssrc != 0 {
            let _ = write!(sdp, "a=ssrc:{} cname:axp-stream\r\n", track.ssrc);
        }
    }
    sdp
}

/// Return whether `sdp_type` is a valid `RTCSdpType` value.
#[must_use]
pub(crate) fn is_valid_sdp_type(sdp_type: &str) -> bool {
    matches!(sdp_type, "offer" | "answer" | "pranswer" | "rollback")
}

/// Validate and parse an RFC 4566 SDP string for a DataChannel session.
pub(crate) fn parse_sdp(raw: &str) -> Result<ParsedSdp, &'static str> {
    if raw.is_empty() {
        return Err("SDP must not be empty");
    }
    if raw.len() > MAX_SDP_BYTES {
        return Err("SDP exceeds maximum allowed size");
    }
    let mut state = SdpParseState::default();
    for raw_line in raw.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        state.consume_line(line)?;
    }
    state.finish()
}

#[derive(Default)]
struct SdpParseState {
    has_version: bool,
    session_id: Option<String>,
    has_session_name: bool,
    has_timing: bool,
    has_application_media: bool,
    ice_ufrag: Option<String>,
    ice_pwd: Option<String>,
    fingerprint: Option<String>,
    sctp_port: Option<u16>,
    mid: Option<String>,
    current_track: Option<SdpMediaTrack>,
    media_tracks: Vec<SdpMediaTrack>,
}

impl SdpParseState {
    fn flush_current_track(&mut self) {
        if let Some(mut track) = self.current_track.take() {
            if track.mid.is_empty() {
                track.mid = self.media_tracks.len().to_string();
            }
            self.media_tracks.push(track);
        }
    }

    fn consume_line(&mut self, line: &str) -> Result<(), &'static str> {
        if line == "v=0" {
            self.has_version = true;
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("o=") {
            let mut parts = rest.split_whitespace();
            let _user = parts.next();
            let sid = parts
                .next()
                .filter(|s| !s.is_empty())
                .ok_or("SDP origin line missing session ID")?;
            if parts.count() < 4 {
                return Err("SDP origin line is malformed");
            }
            self.session_id = Some(sid.to_owned());
            return Ok(());
        }
        if line.starts_with("s=") {
            self.has_session_name = true;
            return Ok(());
        }
        if line.starts_with("t=") {
            self.has_timing = true;
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("m=") {
            self.flush_current_track();
            let mut parts = rest.split_whitespace();
            let media = parts.next().unwrap_or("");
            let _port = parts.next();
            let proto = parts.next().unwrap_or("");
            let fmt = parts.next().unwrap_or("");
            if media == "application" && proto == "UDP/DTLS/SCTP" && fmt == "webrtc-datachannel" {
                self.has_application_media = true;
            } else if matches!(media, "audio" | "video") {
                self.current_track = Some(SdpMediaTrack {
                    kind: media.to_owned(),
                    mid: String::new(),
                    ssrc: 0,
                    msid: None,
                    direction: "sendrecv".to_owned(),
                });
            }
            return Ok(());
        }
        if let Some(attr) = line.strip_prefix("a=") {
            self.consume_attr(attr)?;
        }
        Ok(())
    }

    fn consume_attr(&mut self, attr: &str) -> Result<(), &'static str> {
        if let Some(val) = attr.strip_prefix("ice-ufrag:") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("SDP ice-ufrag must not be empty");
            }
            self.ice_ufrag = Some(trimmed.to_owned());
        } else if let Some(val) = attr.strip_prefix("ice-pwd:") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("SDP ice-pwd must not be empty");
            }
            self.ice_pwd = Some(trimmed.to_owned());
        } else if let Some(val) = attr.strip_prefix("fingerprint:") {
            let fp = val
                .trim()
                .strip_prefix("sha-256 ")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("SDP fingerprint must use sha-256")?;
            self.fingerprint = Some(fp.to_owned());
        } else if let Some(val) = attr.strip_prefix("sctp-port:") {
            let port = val
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or("SDP sctp-port must be a valid port")?;
            self.sctp_port = Some(port);
        } else if let Some(val) = attr.strip_prefix("mid:") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                if let Some(track) = self.current_track.as_mut() {
                    track.mid = trimmed.to_owned();
                }
                if self.mid.is_none() {
                    self.mid = Some(trimmed.to_owned());
                }
            }
        } else if let Some(val) = attr.strip_prefix("ssrc:") {
            if let Some(track) = self.current_track.as_mut()
                && let Some(first) = val.split_whitespace().next()
                && let Ok(ssrc) = first.parse::<u32>()
            {
                track.ssrc = ssrc;
            }
        } else if let Some(val) = attr.strip_prefix("msid:") {
            let trimmed = val.trim();
            if !trimmed.is_empty()
                && let Some(track) = self.current_track.as_mut()
            {
                track.msid = Some(trimmed.to_owned());
            }
        } else if matches!(attr, "sendrecv" | "recvonly" | "sendonly" | "inactive")
            && let Some(track) = self.current_track.as_mut()
        {
            track.direction = attr.to_owned();
        }
        Ok(())
    }

    fn finish(mut self) -> Result<ParsedSdp, &'static str> {
        self.flush_current_track();
        if !self.has_version {
            return Err("SDP missing v=0 line");
        }
        let session_id = self.session_id.ok_or("SDP missing valid o= origin line")?;
        if !self.has_session_name {
            return Err("SDP missing s= session name line");
        }
        if !self.has_timing {
            return Err("SDP missing t= timing line");
        }
        if !self.has_application_media && self.media_tracks.is_empty() {
            return Err("SDP missing m=application or m=audio/m=video line");
        }
        let ice_ufrag = self.ice_ufrag.ok_or("SDP missing a=ice-ufrag attribute")?;
        let ice_pwd = self.ice_pwd.ok_or("SDP missing a=ice-pwd attribute")?;
        let fingerprint = self
            .fingerprint
            .ok_or("SDP missing a=fingerprint:sha-256 attribute")?;
        let sctp_port = if self.has_application_media {
            self.sctp_port.ok_or("SDP missing a=sctp-port attribute")?
        } else {
            self.sctp_port.unwrap_or(DEFAULT_SCTP_PORT)
        };
        Ok(ParsedSdp {
            session_id,
            ice_ufrag,
            ice_pwd,
            fingerprint,
            sctp_port,
            mid: self.mid.unwrap_or_else(|| "0".to_owned()),
            has_application_media: self.has_application_media,
            media_tracks: self.media_tracks,
        })
    }
}

/// Validate an `RTCIceCandidateInit` payload.
pub(crate) fn validate_ice_candidate(
    candidate: &str,
    sdp_mid: Option<&str>,
    sdp_mline_index: Option<i64>,
) -> Result<(), &'static str> {
    if candidate.len() > MAX_ICE_CANDIDATE_BYTES {
        return Err("ICE candidate exceeds maximum allowed size");
    }
    if !candidate.is_empty() && sdp_mid.is_none() && sdp_mline_index.is_none() {
        return Err("ICE candidate requires sdpMid or sdpMLineIndex");
    }
    Ok(())
}

/// Cached prototype handles for WebRTC JS classes in the current VM.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RtcProtos {
    pub(crate) session_desc: Handle,
    pub(crate) ice_candidate: Handle,
    pub(crate) data_channel: Handle,
}

/// Traced `on*` property handlers and `addEventListener` callbacks for RTC objects.
#[derive(Default)]
pub(crate) struct RtcHandlers {
    props: HashMap<String, JsValue>,
    listeners: Vec<(String, JsValue)>,
}

impl RtcHandlers {
    pub(crate) fn get_prop_handler(&self, name: &str) -> JsValue {
        self.props.get(name).copied().unwrap_or_else(js_null)
    }

    pub(crate) fn set_prop_handler(&mut self, name: &str, val: JsValue) {
        if is_callable(val) {
            self.props.insert(name.to_owned(), val);
        } else {
            self.props.remove(name);
        }
    }

    pub(crate) fn add_listener(&mut self, event_type: &str, cb: JsValue) {
        if is_callable(cb)
            && !self
                .listeners
                .iter()
                .any(|(t, f)| t == event_type && f.as_handle() == cb.as_handle())
        {
            self.listeners.push((event_type.to_owned(), cb));
        }
    }

    pub(crate) fn remove_listener(&mut self, event_type: &str, cb: JsValue) {
        self.listeners
            .retain(|(t, f)| !(t == event_type && f.as_handle() == cb.as_handle()));
    }

    pub(crate) fn snapshot(&self, event_type: &str) -> Vec<JsValue> {
        let mut out = Vec::new();
        if let Some(&cb) = self.props.get(&format!("on{event_type}")) {
            out.push(cb);
        }
        for (t, cb) in &self.listeners {
            if t == event_type {
                out.push(*cb);
            }
        }
        out
    }

    pub(crate) fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &v in self.props.values() {
            visitor(v);
        }
        for &(_, v) in &self.listeners {
            visitor(v);
        }
    }
}

pub(crate) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(crate) fn reject_dom(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let err = make_dom_exception_obj(vm, name, msg)?;
    make_rejected_promise(vm, err)
}

pub(crate) fn make_event(vm: &mut Vm, event_type: &str, target: Handle) -> EcmaResult<Handle> {
    let ev = alloc_object(vm)?;
    let tval = js_str(vm, event_type)?;
    set_prop(vm, ev, "type", tval)?;
    set_prop(vm, ev, "target", JsValue::from_handle(target))?;
    set_prop(vm, ev, "currentTarget", JsValue::from_handle(target))?;
    Ok(ev)
}

pub(crate) fn define_ro_prop<F>(vm: &mut Vm, proto: Handle, name: &str, getter: F) -> EcmaResult<()>
where
    F: Fn(&mut Vm, JsValue) -> EcmaResult<JsValue> + 'static,
{
    define_accessor(
        vm,
        proto,
        name,
        Some(Box::new(move |vm, this, _| getter(vm, this))),
        None,
    )
}

pub(crate) fn build_session_desc(vm: &mut Vm, sdp_type: &str, sdp: &str) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<RtcProtos>(vm).map(|p| p.session_desc);
    let obj = alloc_object_with_proto(vm, proto)?;
    let (t, s) = (js_str(vm, sdp_type)?, js_str(vm, sdp)?);
    define_readonly_prop(vm, obj, "type", t)?;
    define_readonly_prop(vm, obj, "sdp", s)?;
    Ok(JsValue::from_handle(obj))
}

pub(crate) fn build_ice_candidate(
    vm: &mut Vm,
    candidate: &str,
    sdp_mid: Option<&str>,
    sdp_mline_index: Option<i64>,
) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<RtcProtos>(vm).map(|p| p.ice_candidate);
    let obj = alloc_object_with_proto(vm, proto)?;
    let cand_v = js_str(vm, candidate)?;
    let mid_v = match sdp_mid {
        Some(m) => js_str(vm, m)?,
        None => js_null(),
    };
    let idx_v = sdp_mline_index.map_or_else(js_null, |i| js_num(i as f64));
    define_readonly_prop(vm, obj, "candidate", cand_v)?;
    define_readonly_prop(vm, obj, "sdpMid", mid_v)?;
    define_readonly_prop(vm, obj, "sdpMLineIndex", idx_v)?;
    Ok(JsValue::from_handle(obj))
}

pub(crate) fn session_desc_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (sdp_type, sdp) = match arg(args, 0).as_handle() {
        Some(h) => {
            let t = get_prop(vm, h, "type").unwrap_or_else(|_| js_undef());
            let s = get_prop(vm, h, "sdp").unwrap_or_else(|_| js_undef());
            (
                if t.is_nullish() {
                    String::new()
                } else {
                    vm.format_value(t)
                },
                if s.is_nullish() {
                    String::new()
                } else {
                    vm.format_value(s)
                },
            )
        }
        None => (String::new(), String::new()),
    };
    build_session_desc(vm, &sdp_type, &sdp)
}

pub(crate) fn session_desc_to_json(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("Invalid RTCSessionDescription receiver"));
    };
    let (t, s) = (get_prop(vm, h, "type")?, get_prop(vm, h, "sdp")?);
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "type", t)?;
    set_prop(vm, obj, "sdp", s)?;
    Ok(JsValue::from_handle(obj))
}

pub(crate) fn ice_candidate_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (cand, mid, mline) = read_ice_candidate_init(vm, arg(args, 0))?;
    build_ice_candidate(vm, &cand, mid.as_deref(), mline)
}

pub(crate) fn ice_candidate_to_json(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("Invalid RTCIceCandidate receiver"));
    };
    let cand = get_prop(vm, h, "candidate")?;
    let mid = get_prop(vm, h, "sdpMid")?;
    let idx = get_prop(vm, h, "sdpMLineIndex")?;
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "candidate", cand)?;
    set_prop(vm, obj, "sdpMid", mid)?;
    set_prop(vm, obj, "sdpMLineIndex", idx)?;
    Ok(JsValue::from_handle(obj))
}

pub(crate) fn read_sdp_init(vm: &mut Vm, val: JsValue) -> Result<(String, String), &'static str> {
    let Some(h) = val.as_handle() else {
        return Err("Session description must be an object");
    };
    let t = get_prop(vm, h, "type").map_err(|_| "Missing SDP type")?;
    let s = get_prop(vm, h, "sdp").map_err(|_| "Missing SDP string")?;
    let (sdp_type, sdp) = (vm.format_value(t), vm.format_value(s));
    if !is_valid_sdp_type(&sdp_type) {
        return Err("Invalid RTCSdpType");
    }
    Ok((sdp_type, sdp))
}

pub(crate) fn read_ice_candidate_init(
    vm: &mut Vm,
    val: JsValue,
) -> EcmaResult<(String, Option<String>, Option<i64>)> {
    let Some(h) = val.as_handle() else {
        return Ok((String::new(), None, None));
    };
    let c = get_prop(vm, h, "candidate").unwrap_or_else(|_| js_undef());
    let m = get_prop(vm, h, "sdpMid").unwrap_or_else(|_| js_undef());
    let i = get_prop(vm, h, "sdpMLineIndex").unwrap_or_else(|_| js_undef());
    let cand = if c.is_nullish() {
        String::new()
    } else {
        vm.format_value(c)
    };
    let mid = (!m.is_nullish()).then(|| vm.format_value(m));
    let idx = (!i.is_nullish())
        .then(|| vm.to_number(i))
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as i64);
    Ok((cand, mid, idx))
}

pub(crate) fn extract_binary_payload(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let h = val.as_handle()?;
    match vm.heap.cell(h) {
        Some(CellRef::ArrayBuffer(ab)) => Some(ab.data.clone()),
        Some(CellRef::TypedArray(ta)) => {
            let end = ta
                .byte_offset
                .checked_add(ta.length.checked_mul(ta.kind.byte_width())?)?;
            Some(
                vm.heap
                    .buffer_bytes(ta.buffer)?
                    .get(ta.byte_offset..end)?
                    .to_vec(),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_generated_sdp() {
        let sid = make_session_id(1, 42);
        let ufrag = generate_ice_ufrag(1);
        let pwd = generate_ice_pwd(1);
        let fp = generate_fingerprint(1);
        let sdp = generate_sdp(&sid, &ufrag, &pwd, &fp, "actpass");
        let parsed = parse_sdp(&sdp).unwrap();
        assert_eq!(parsed.session_id, sid);
        assert_eq!(parsed.ice_ufrag, ufrag);
        assert_eq!(parsed.ice_pwd, pwd);
        assert_eq!(parsed.fingerprint, fp);
        assert_eq!(parsed.sctp_port, DEFAULT_SCTP_PORT);
        assert_eq!(parsed.mid, "0");
    }

    #[test]
    fn roundtrip_sdp_with_audio_and_video_tracks() {
        let sid = make_session_id(7, 99);
        let ufrag = generate_ice_ufrag(7);
        let pwd = generate_ice_pwd(7);
        let fp = generate_fingerprint(7);
        let tracks = vec![
            SdpMediaTrack {
                kind: "audio".to_owned(),
                mid: "1".to_owned(),
                ssrc: 1001,
                msid: Some("stream-1 audio-1".to_owned()),
                direction: "sendrecv".to_owned(),
            },
            SdpMediaTrack {
                kind: "video".to_owned(),
                mid: "2".to_owned(),
                ssrc: 1002,
                msid: Some("stream-1 video-1".to_owned()),
                direction: "recvonly".to_owned(),
            },
        ];
        let sdp = generate_sdp_with_tracks(&sid, &ufrag, &pwd, &fp, "actpass", &tracks);
        let parsed = parse_sdp(&sdp).unwrap();
        assert!(parsed.has_application_media);
        assert_eq!(parsed.media_tracks, tracks);
    }

    #[test]
    fn parses_media_only_sdp_without_application() {
        let fp = generate_fingerprint(3);
        let sdp = format!(
            "v=0\r\n\
             o=- 12345 2 IN IP4 127.0.0.1\r\n\
             s=-\r\n\
             t=0 0\r\n\
             m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
             a=ice-ufrag:ufragV\r\n\
             a=ice-pwd:passwordV123456789012345\r\n\
             a=fingerprint:sha-256 {fp}\r\n\
             a=mid:1\r\n\
             a=sendrecv\r\n\
             a=msid:s1 t1\r\n\
             a=ssrc:4242 cname:test\r\n"
        );
        let parsed = parse_sdp(&sdp).unwrap();
        assert!(!parsed.has_application_media);
        assert_eq!(parsed.media_tracks.len(), 1);
        assert_eq!(parsed.media_tracks[0].kind, "video");
        assert_eq!(parsed.media_tracks[0].mid, "1");
        assert_eq!(parsed.media_tracks[0].ssrc, 4242);
        assert_eq!(parsed.media_tracks[0].msid.as_deref(), Some("s1 t1"));
        assert_eq!(parsed.media_tracks[0].direction, "sendrecv");
    }

    #[test]
    fn rejects_malformed_sdp() {
        assert!(parse_sdp("").is_err());
        assert!(parse_sdp("not-sdp").is_err());
        assert!(parse_sdp("v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n").is_err());
    }
}
