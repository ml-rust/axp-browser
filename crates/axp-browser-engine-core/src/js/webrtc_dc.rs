//! `RTCDataChannel` host data, prototype installation, pairing, and messaging helpers.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object_with_proto, arg, arg_opt_str, arg_str, define_accessor, define_stateless_method,
    get_this_data, get_this_data_mut, get_vm_data, js_bool, js_null, js_num, js_str, js_undef,
    set_prop, throw_dom_exception, type_error,
};
use crate::js::fetch_response::{alloc_array_buffer, alloc_uint8_array};
use crate::js::webrtc::{RtcPeerData, channel_handle, dispatch_peer_event, registry_mut};
use crate::js::webrtc_sdp::{
    MAX_DATA_CHANNEL_PAYLOAD_BYTES, RtcHandlers, RtcProtos, define_ro_prop, extract_binary_payload,
    make_event,
};

pub(super) struct RtcDataChannelData {
    pub(super) paired_channel_uid: Option<u64>,
    pub(super) label: String,
    pub(super) id: u16,
    pub(super) ordered: bool,
    pub(super) ready_state: String,
    pub(super) buffered_amount: usize,
    pub(super) binary_type: String,
    pub(super) handlers: RtcHandlers,
}

impl HostData for RtcDataChannelData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        self.handlers.trace(visitor);
    }
}

pub(super) fn emit_dc_event(
    vm: &mut Vm,
    dc_h: Handle,
    event_type: &str,
    ev: Handle,
) -> EcmaResult<()> {
    let cbs = vm
        .host_data::<RtcDataChannelData>(dc_h)
        .map(|d| d.handlers.snapshot(event_type))
        .unwrap_or_default();
    let (this_v, ev_v) = (JsValue::from_handle(dc_h), JsValue::from_handle(ev));
    for cb in cbs {
        let _ = vm.call_value(cb, this_v, &[ev_v])?;
    }
    Ok(())
}

pub(super) fn build_data_channel(
    vm: &mut Vm,
    label: String,
    id: u16,
    ordered: bool,
) -> EcmaResult<(u64, Handle)> {
    let proto = get_vm_data::<RtcProtos>(vm).map(|p| p.data_channel);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(
        obj,
        Box::new(RtcDataChannelData {
            paired_channel_uid: None,
            label,
            id,
            ordered,
            ready_state: "connecting".to_owned(),
            buffered_amount: 0,
            binary_type: "arraybuffer".to_owned(),
            handlers: RtcHandlers::default(),
        }),
    )?;
    let reg = registry_mut(vm)?;
    let uid = reg.alloc_channel_uid();
    reg.channels.insert(uid, obj);
    Ok((uid, obj))
}

pub(super) fn data_channel_ctor(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

pub(super) fn install_data_channel_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_ro_prop(vm, proto, "label", |vm, t| {
        let s = get_this_data::<RtcDataChannelData>(vm, t)
            .map(|d| d.label.clone())
            .unwrap_or_default();
        js_str(vm, &s)
    })?;
    define_ro_prop(vm, proto, "id", |vm, t| {
        Ok(get_this_data::<RtcDataChannelData>(vm, t)
            .map_or_else(js_null, |d| js_num(f64::from(d.id))))
    })?;
    define_ro_prop(vm, proto, "ordered", |vm, t| {
        Ok(js_bool(
            get_this_data::<RtcDataChannelData>(vm, t).is_some_and(|d| d.ordered),
        ))
    })?;
    define_ro_prop(vm, proto, "readyState", |vm, t| {
        let s = get_this_data::<RtcDataChannelData>(vm, t)
            .map(|d| d.ready_state.clone())
            .unwrap_or_else(|| "closed".to_owned());
        js_str(vm, &s)
    })?;
    define_ro_prop(vm, proto, "bufferedAmount", |vm, t| {
        Ok(js_num(
            get_this_data::<RtcDataChannelData>(vm, t).map_or(0.0, |d| d.buffered_amount as f64),
        ))
    })?;
    define_accessor(
        vm,
        proto,
        "binaryType",
        Some(Box::new(|vm, t, _| {
            let s = get_this_data::<RtcDataChannelData>(vm, t)
                .map(|d| d.binary_type.clone())
                .unwrap_or_else(|| "arraybuffer".to_owned());
            js_str(vm, &s)
        })),
        Some(Box::new(|vm, t, args| {
            let v = arg_str(vm, args, 0);
            if matches!(v.as_str(), "arraybuffer" | "blob")
                && let Some(d) = get_this_data_mut::<RtcDataChannelData>(vm, t)
            {
                d.binary_type = v;
            }
            Ok(js_undef())
        })),
    )?;
    for prop in ["onopen", "onmessage", "onclose", "onerror"] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, t, _| {
                Ok(get_this_data::<RtcDataChannelData>(vm, t)
                    .map_or_else(js_null, |d| d.handlers.get_prop_handler(prop)))
            })),
            Some(Box::new(move |vm, t, args| {
                if let Some(d) = get_this_data_mut::<RtcDataChannelData>(vm, t) {
                    d.handlers.set_prop_handler(prop, arg(args, 0));
                }
                Ok(js_undef())
            })),
        )?;
    }
    define_stateless_method(vm, proto, "send", dc_send)?;
    define_stateless_method(vm, proto, "close", dc_close)?;
    define_stateless_method(vm, proto, "addEventListener", dc_add_listener)?;
    define_stateless_method(vm, proto, "removeEventListener", dc_remove_listener)?;
    Ok(())
}

pub(super) fn pair_queued_channels(vm: &mut Vm, src_h: Handle, dst_h: Handle) -> EcmaResult<()> {
    let uids = vm
        .host_data::<RtcPeerData>(src_h)
        .map(|p| p.local_channel_uids.clone())
        .unwrap_or_default();
    for local_uid in uids {
        let Some(local_h) = channel_handle(vm, local_uid) else {
            continue;
        };
        let Some((label, id, ordered)) =
            vm.host_data::<RtcDataChannelData>(local_h).and_then(|d| {
                (d.paired_channel_uid.is_none() && d.ready_state != "closed")
                    .then(|| (d.label.clone(), d.id, d.ordered))
            })
        else {
            continue;
        };
        link_and_open_channel_pair(vm, local_uid, local_h, dst_h, label, id, ordered)?;
    }
    Ok(())
}

pub(super) fn link_and_open_channel_pair(
    vm: &mut Vm,
    local_uid: u64,
    local_h: Handle,
    dst_h: Handle,
    label: String,
    id: u16,
    ordered: bool,
) -> EcmaResult<()> {
    let (remote_uid, remote_h) = build_data_channel(vm, label, id, ordered)?;
    if let Some(p) = vm.host_data_mut::<RtcPeerData>(dst_h) {
        p.remote_channel_uids.push(remote_uid);
    }
    if let Some(d) = vm.host_data_mut::<RtcDataChannelData>(local_h) {
        d.paired_channel_uid = Some(remote_uid);
        d.ready_state = "open".to_owned();
    }
    if let Some(d) = vm.host_data_mut::<RtcDataChannelData>(remote_h) {
        d.paired_channel_uid = Some(local_uid);
        d.ready_state = "open".to_owned();
    }
    let dc_ev = make_event(vm, "datachannel", dst_h)?;
    set_prop(vm, dc_ev, "channel", JsValue::from_handle(remote_h))?;
    dispatch_peer_event(vm, dst_h, "datachannel", dc_ev)?;
    let open_l = make_event(vm, "open", local_h)?;
    emit_dc_event(vm, local_h, "open", open_l)?;
    let open_r = make_event(vm, "open", remote_h)?;
    emit_dc_event(vm, remote_h, "open", open_r)?;
    Ok(())
}

pub(super) fn close_channel_handle(vm: &mut Vm, dc_h: Handle) -> EcmaResult<()> {
    let paired_uid = {
        let Some(d) = vm.host_data_mut::<RtcDataChannelData>(dc_h) else {
            return Ok(());
        };
        if d.ready_state == "closed" {
            return Ok(());
        }
        d.ready_state = "closed".to_owned();
        d.paired_channel_uid.take()
    };
    let ev = make_event(vm, "close", dc_h)?;
    emit_dc_event(vm, dc_h, "close", ev)?;
    if let Some(p_uid) = paired_uid
        && let Some(peer_dc_h) = channel_handle(vm, p_uid)
    {
        close_channel_handle(vm, peer_dc_h)?;
    }
    Ok(())
}

fn dc_send(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(dc_h) = this.as_handle() else {
        return Err(type_error("Invalid RTCDataChannel receiver"));
    };
    let (ready_state, paired_uid) = match vm.host_data::<RtcDataChannelData>(dc_h) {
        Some(d) => (d.ready_state.clone(), d.paired_channel_uid),
        None => return Err(type_error("Invalid RTCDataChannel receiver")),
    };
    if ready_state != "open" {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "RTCDataChannel is not open",
        ));
    }
    let val = arg(args, 0);
    let binary = extract_binary_payload(vm, val);
    let text = binary.is_none().then(|| vm.format_value(val));
    let len = binary
        .as_ref()
        .map_or_else(|| text.as_deref().map_or(0, str::len), Vec::len);
    if len > MAX_DATA_CHANNEL_PAYLOAD_BYTES {
        return Err(type_error("RTCDataChannel payload exceeds 256 KiB limit"));
    }
    let Some(target_h) = paired_uid.and_then(|uid| channel_handle(vm, uid)) else {
        return Ok(js_undef());
    };
    let Some(bin_type) = vm
        .host_data::<RtcDataChannelData>(target_h)
        .filter(|d| d.ready_state == "open")
        .map(|d| d.binary_type.clone())
    else {
        return Ok(js_undef());
    };
    let delivered = match (binary, text) {
        (Some(bytes), _) if bin_type == "arraybuffer" => {
            JsValue::from_handle(alloc_array_buffer(vm, bytes)?)
        }
        (Some(bytes), _) => JsValue::from_handle(alloc_uint8_array(vm, bytes)?),
        (None, Some(s)) => js_str(vm, &s)?,
        (None, None) => js_undef(),
    };
    let ev = make_event(vm, "message", target_h)?;
    set_prop(vm, ev, "data", delivered)?;
    emit_dc_event(vm, target_h, "message", ev)?;
    Ok(js_undef())
}

fn dc_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(dc_h) = this.as_handle() {
        close_channel_handle(vm, dc_h)?;
    }
    Ok(js_undef())
}

fn dc_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ev = arg_opt_str(vm, args, 0).unwrap_or_default();
    if let Some(d) = get_this_data_mut::<RtcDataChannelData>(vm, this) {
        d.handlers.add_listener(&ev, arg(args, 1));
    }
    Ok(js_undef())
}

fn dc_remove_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ev = arg_opt_str(vm, args, 0).unwrap_or_default();
    if let Some(d) = get_this_data_mut::<RtcDataChannelData>(vm, this) {
        d.handlers.remove_listener(&ev, arg(args, 1));
    }
    Ok(js_undef())
}
