//! `MessageChannel`, `MessagePort`, and bounded `structuredClone`.

use std::cell::Cell;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    Trace, js_string,
};
use boa_gc::GcRefCell;

use super::abort_sched::enqueue_microtask;
use super::helpers::{make_fn, read_str_arg, register_ctor};

const MAX_PORT_QUEUE: usize = 4096;
const MAX_PORT_LISTENERS: usize = 256;

#[derive(Default, Trace, Finalize, JsData)]
struct MessagePortQueue {
    entries: GcRefCell<Vec<(JsObject, JsValue)>>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct MessagePortData {
    peer: GcRefCell<Option<JsObject>>,
    #[unsafe_ignore_trace]
    closed: Cell<bool>,
    onmessage: GcRefCell<Option<JsObject>>,
    listeners: GcRefCell<Vec<JsObject>>,
}

/// Register the global `MessageChannel` constructor and delivery queue.
pub(crate) fn install_message_channel(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    context.insert_data(MessagePortQueue::default());
    register_ctor(
        context,
        window_obj,
        "MessageChannel",
        0,
        message_channel_ctor,
    )
}

fn build_message_port(ctx: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let om_g = make_fn(ctx, "get onmessage", 0, port_get_onmessage);
    let om_s = make_fn(ctx, "set onmessage", 1, port_set_onmessage);
    ObjectInitializer::with_native_data(MessagePortData::default(), ctx)
        .accessor(js_string!("onmessage"), Some(om_g), Some(om_s), attrs)
        .function(
            NativeFunction::from_fn_ptr(port_post_message),
            js_string!("postMessage"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(port_start),
            js_string!("start"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(port_close),
            js_string!("close"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(port_add_listener),
            js_string!("addEventListener"),
            2,
        )
        .build()
}

fn message_channel_ctor(
    _this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let port1 = build_message_port(ctx);
    let port2 = build_message_port(ctx);
    if let Some(d1) = port1.downcast_ref::<MessagePortData>()
        && let Ok(mut peer) = d1.peer.try_borrow_mut()
    {
        *peer = Some(port2.clone());
    }
    if let Some(d2) = port2.downcast_ref::<MessagePortData>()
        && let Ok(mut peer) = d2.peer.try_borrow_mut()
    {
        *peer = Some(port1.clone());
    }
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("port1"), port1, attrs)
        .property(js_string!("port2"), port2, attrs)
        .build()
        .into())
}

fn port_get_onmessage(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(this
        .as_object()
        .and_then(|o| {
            o.downcast_ref::<MessagePortData>()
                .and_then(|d| d.onmessage.try_borrow().ok()?.clone())
        })
        .map_or_else(JsValue::null, JsValue::from))
}

fn port_set_onmessage(this: &JsValue, args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(o) = this.as_object()
        && let Some(d) = o.downcast_ref::<MessagePortData>()
        && let Ok(mut om) = d.onmessage.try_borrow_mut()
    {
        *om = args
            .get_or_undefined(0)
            .as_object()
            .filter(JsObject::is_callable);
    }
    Ok(JsValue::undefined())
}

fn port_start(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn port_close(this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(o) = this.as_object()
        && let Some(d) = o.downcast_ref::<MessagePortData>()
    {
        d.closed.set(true);
    }
    Ok(JsValue::undefined())
}

fn port_add_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if read_str_arg(args, 0, "event type", ctx)?.eq_ignore_ascii_case("message")
        && let Some(cb) = args
            .get_or_undefined(1)
            .as_object()
            .filter(JsObject::is_callable)
        && let Some(o) = this.as_object()
        && let Some(d) = o.downcast_ref::<MessagePortData>()
        && let Ok(mut listeners) = d.listeners.try_borrow_mut()
    {
        if listeners.len() >= MAX_PORT_LISTENERS {
            return Err(JsNativeError::range()
                .with_message("MessagePort listener limit exceeded")
                .into());
        }
        listeners.push(cb);
    }
    Ok(JsValue::undefined())
}

fn port_post_message(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let peer = this.as_object().and_then(|o| {
        let d = o.downcast_ref::<MessagePortData>()?;
        if d.closed.get() {
            None
        } else {
            d.peer.try_borrow().ok()?.clone()
        }
    });
    let Some(peer) = peer else {
        return Ok(JsValue::undefined());
    };
    let cloned = structured_clone_value(args.get_or_undefined(0), ctx, 0)?;
    let Some(q) = ctx.get_data::<MessagePortQueue>() else {
        return Ok(JsValue::undefined());
    };
    let mut entries = q
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("MessagePort queue re-entrancy error"))?;
    if entries.len() >= MAX_PORT_QUEUE {
        return Err(JsNativeError::range()
            .with_message("MessagePort queue limit exceeded")
            .into());
    }
    entries.push((peer, cloned));
    drop(entries);
    let cb: JsObject =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(deliver_port_msg))
            .name(js_string!("deliverPortMessage"))
            .length(0)
            .constructor(false)
            .build()
            .into();
    enqueue_microtask(ctx, cb)?;
    Ok(JsValue::undefined())
}

fn deliver_port_msg(_this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let next = ctx.get_data::<MessagePortQueue>().and_then(|q| {
        let mut e = q.entries.try_borrow_mut().ok()?;
        if e.is_empty() {
            None
        } else {
            Some(e.remove(0))
        }
    });
    let Some((peer, data)) = next else {
        return Ok(JsValue::undefined());
    };
    let Some((closed, cbs)) = peer.downcast_ref::<MessagePortData>().map(|d| {
        let mut cbs = d
            .listeners
            .try_borrow()
            .ok()
            .map(|l| l.clone())
            .unwrap_or_default();
        if let Ok(om) = d.onmessage.try_borrow()
            && let Some(om) = om.clone()
        {
            cbs.insert(0, om);
        }
        (d.closed.get(), cbs)
    }) else {
        return Ok(JsValue::undefined());
    };
    if closed || cbs.is_empty() {
        return Ok(JsValue::undefined());
    }
    let peer_val: JsValue = peer.into();
    let ev: JsValue = ObjectInitializer::new(ctx)
        .property(
            js_string!("type"),
            js_string!("message"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("data"),
            data,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("target"),
            peer_val.clone(),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into();
    for cb in cbs {
        cb.call(&peer_val, std::slice::from_ref(&ev), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn structured_clone_value(val: &JsValue, ctx: &mut Context, depth: usize) -> JsResult<JsValue> {
    if depth > 32 {
        return Err(JsNativeError::error()
            .with_message("DataCloneError: max clone depth exceeded")
            .into());
    }
    let Some(obj) = val.as_object() else {
        return Ok(val.clone());
    };
    if let Ok(ab) = boa_engine::object::builtins::JsArrayBuffer::from_object(obj.clone()) {
        let bytes = ab.data().map(|d| d.to_vec()).unwrap_or_default();
        let aligned = boa_engine::object::builtins::AlignedVec::from_iter(0, bytes);
        return Ok(
            boa_engine::object::builtins::JsArrayBuffer::from_byte_block(aligned, ctx)?.into(),
        );
    }
    if let Ok(ta) = boa_engine::object::builtins::JsTypedArray::from_object(obj.clone()) {
        let (len, off) = (ta.byte_length(ctx)?, ta.byte_offset(ctx)?);
        let bytes = ta
            .buffer(ctx)?
            .as_object()
            .and_then(|b| boa_engine::object::builtins::JsArrayBuffer::from_object(b).ok())
            .and_then(|ab| {
                ab.data()
                    .and_then(|d| d.get(off..off.saturating_add(len)).map(<[u8]>::to_vec))
            })
            .unwrap_or_default();
        return Ok(boa_engine::object::builtins::JsUint8Array::from_iter(bytes, ctx)?.into());
    }
    if obj.is_array() {
        let len = obj.get(js_string!("length"), ctx)?.to_u32(ctx)?;
        let arr = boa_engine::object::builtins::JsArray::new(ctx);
        for i in 0..len {
            let cloned = structured_clone_value(&obj.get(i, ctx)?, ctx, depth + 1)?;
            arr.push(cloned, ctx)?;
        }
        return Ok(arr.into());
    }
    let out = ObjectInitializer::new(ctx).build();
    for k in obj.own_property_keys(ctx)? {
        let cloned = structured_clone_value(&obj.get(k.clone(), ctx)?, ctx, depth + 1)?;
        let _ = out.create_data_property_or_throw(k, cloned, ctx);
    }
    Ok(out.into())
}

pub(super) fn global_structured_clone(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    structured_clone_value(args.get_or_undefined(0), ctx, 0)
}
