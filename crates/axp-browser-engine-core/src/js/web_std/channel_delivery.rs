//! MessagePort delivery helper extracted from [`super::channel`].

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::channel::MessagePortData;
use crate::js::ecmar_rt::{alloc_array, alloc_object, define_readonly_prop, js_str, js_undef};
use crate::js::gc_roots::{push_gc_root, push_gc_roots};
use crate::js::iframe_lifecycle::with_child_frame_globals;

pub(super) fn deliver_port_msg_inner(
    vm: &mut Vm,
    peer: Handle,
    peer_val: JsValue,
    data: JsValue,
    ports: &[Handle],
) -> EcmaResult<JsValue> {
    let Some((closed, cbs)) = vm.host_data::<MessagePortData>(peer).and_then(|d| {
        let inner = d.inner.try_borrow().ok()?;
        let mut cbs = inner.listeners.clone();
        if let Some(om) = inner.onmessage {
            cbs.insert(0, om);
        }
        Some((inner.closed.get(), cbs))
    }) else {
        return Ok(js_undef());
    };
    if closed || cbs.is_empty() {
        return Ok(js_undef());
    }
    let cb_vals: Vec<JsValue> = cbs.iter().map(|l| l.callback).collect();
    push_gc_roots(vm, &cb_vals);
    let ports_arr = alloc_array(
        vm,
        ports.iter().copied().map(JsValue::from_handle).collect(),
    )?;
    let ev = alloc_object(vm)?;
    let ev_val = JsValue::from_handle(ev);
    push_gc_root(vm, ev_val);
    let msg_type = js_str(vm, "message")?;
    define_readonly_prop(vm, ev, "type", msg_type)?;
    define_readonly_prop(vm, ev, "data", data)?;
    define_readonly_prop(vm, ev, "target", peer_val)?;
    define_readonly_prop(vm, ev, "ports", JsValue::from_handle(ports_arr))?;
    for listener in cbs {
        if crate::js::events::is_valid_listener(listener.callback) {
            let _ = with_child_frame_globals(vm, listener.doc_id, |vm| {
                crate::js::events::invoke_event_listener(vm, listener.callback, peer_val, ev_val)
            })?;
        }
    }
    Ok(js_undef())
}
