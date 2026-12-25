use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, define_accessor, define_method, define_readonly_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_undef, make_pending_promise,
    make_resolved_promise, type_error,
};

use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

use super::helpers::{read_hwm, read_opt_fn};

pub(super) struct WritableInner {
    pub(super) doc_id: Option<u32>,
    pub(super) locked: bool,
    pub(super) closed: bool,
    pub(super) aborted: bool,
    pub(super) sink: JsValue,
    pub(super) write_fn: Option<JsValue>,
    pub(super) close_fn: Option<JsValue>,
    pub(super) abort_fn: Option<JsValue>,
    pub(super) controller_handle: Option<Handle>,
    pub(super) ready_promise: Option<Handle>,
    pub(super) closed_promise: Option<Handle>,
    pub(super) closed_resolve: Option<JsValue>,
    pub(super) high_water_mark: f64,
}

impl WritableInner {
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.sink);
        for v in [
            self.write_fn,
            self.close_fn,
            self.abort_fn,
            self.closed_resolve,
        ]
        .into_iter()
        .flatten()
        {
            visitor(v);
        }
        for h in [
            self.controller_handle,
            self.ready_promise,
            self.closed_promise,
        ]
        .into_iter()
        .flatten()
        {
            visitor(JsValue::from_handle(h));
        }
    }
}

#[derive(Clone)]
pub(super) struct WritableData(pub(super) Rc<RefCell<WritableInner>>);

impl HostData for WritableData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(s) = self.0.try_borrow() {
            s.trace(visitor);
        }
    }
}

#[derive(Clone)]
struct WriterData {
    stream: Rc<RefCell<WritableInner>>,
    released: Rc<RefCell<bool>>,
}

impl HostData for WriterData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(s) = self.stream.try_borrow() {
            s.trace(visitor);
        }
    }
}

pub(super) fn build_writable_obj(
    vm: &mut Vm,
    state: Rc<RefCell<WritableInner>>,
) -> EcmaResult<Handle> {
    let (closed_p, closed_res, _) = make_pending_promise(vm)?;
    let ready_p = make_resolved_promise(vm, js_undef())?;
    if let Ok(mut s) = state.try_borrow_mut() {
        s.closed_promise = Some(closed_p);
        s.closed_resolve = Some(closed_res);
        s.ready_promise = ready_p.as_handle();
    }
    let proto = super::helpers::writable_stream_proto(vm);
    let obj = install_host_data_object(vm, proto, WritableData(state))?;
    define_accessor(
        vm,
        obj,
        "locked",
        Some(Box::new(|vm, this, _| {
            let locked = get_this_data::<WritableData>(vm, this)
                .ok_or_else(|| type_error("invalid WritableStream"))?
                .0
                .try_borrow()
                .is_ok_and(|s| s.locked);
            Ok(js_bool(locked))
        })),
        None,
    )?;
    define_method(vm, obj, "getWriter", Box::new(writable_get_writer))?;
    define_method(
        vm,
        obj,
        "abort",
        Box::new(|vm, this, args| {
            let s = get_this_data::<WritableData>(vm, this)
                .ok_or_else(|| type_error("invalid WritableStream"))?
                .0
                .clone();
            abort_writable(vm, &s, arg(args, 0))
        }),
    )?;
    define_method(
        vm,
        obj,
        "close",
        Box::new(|vm, this, _| {
            let s = get_this_data::<WritableData>(vm, this)
                .ok_or_else(|| type_error("invalid WritableStream"))?
                .0
                .clone();
            close_writable(vm, &s)?;
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    Ok(obj)
}

pub(super) fn writable_stream_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let sink_val = arg(args, 0);
    let sink = sink_val.as_handle();
    let state = Rc::new(RefCell::new(WritableInner {
        doc_id,
        locked: false,
        closed: false,
        aborted: false,
        sink: sink_val,
        write_fn: read_opt_fn(vm, sink, "write"),
        close_fn: read_opt_fn(vm, sink, "close"),
        abort_fn: read_opt_fn(vm, sink, "abort"),
        controller_handle: None,
        ready_promise: None,
        closed_promise: None,
        closed_resolve: None,
        high_water_mark: read_hwm(vm, arg(args, 1)),
    }));
    let ctrl = install_host_data_object(vm, vm.object_proto(), WritableData(Rc::clone(&state)))?;
    if let Ok(mut s) = state.try_borrow_mut() {
        s.controller_handle = Some(ctrl);
    }
    let obj = build_writable_obj(vm, state)?;
    if let Some(start_fn) = read_opt_fn(vm, sink, "start") {
        let _ = call_in_doc(
            vm,
            doc_id,
            start_fn,
            arg(args, 0),
            &[JsValue::from_handle(ctrl)],
        )?;
    }
    Ok(JsValue::from_handle(obj))
}

pub(super) fn write_into_writable(
    vm: &mut Vm,
    state: &Rc<RefCell<WritableInner>>,
    chunk: JsValue,
) -> EcmaResult<()> {
    let (doc_id, sink, write_fn, ctrl, closed, aborted) = {
        let s = state
            .try_borrow()
            .map_err(|_| type_error("WritableStream busy"))?;
        (
            s.doc_id,
            s.sink,
            s.write_fn,
            s.controller_handle,
            s.closed,
            s.aborted,
        )
    };
    if closed || aborted {
        return Err(type_error("Cannot write to closed or aborted stream"));
    }
    if let Some(f) = write_fn {
        let _ = call_in_doc(
            vm,
            doc_id,
            f,
            sink,
            &[chunk, ctrl.map_or_else(js_undef, JsValue::from_handle)],
        )?;
    }
    Ok(())
}

pub(super) fn close_writable(vm: &mut Vm, state: &Rc<RefCell<WritableInner>>) -> EcmaResult<()> {
    let (doc_id, sink, close_fn, closed_res, already) = {
        let mut s = state
            .try_borrow_mut()
            .map_err(|_| type_error("WritableStream busy"))?;
        let already = s.closed || s.aborted;
        s.closed = true;
        (
            s.doc_id,
            s.sink,
            s.close_fn,
            s.closed_resolve.take(),
            already,
        )
    };
    if already {
        return Ok(());
    }
    let mark = save_gc_roots(vm);
    push_gc_root(vm, sink);
    if let Some(f) = close_fn {
        push_gc_root(vm, f);
    }
    if let Some(res) = closed_res {
        push_gc_root(vm, res);
    }
    let call_res = (|| -> EcmaResult<()> {
        if let Some(f) = close_fn {
            let _ = call_in_doc(vm, doc_id, f, sink, &[])?;
        }
        if let Some(res) = closed_res {
            let _ = vm.call_value(res, js_undef(), &[js_undef()])?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    call_res
}

fn abort_writable(
    vm: &mut Vm,
    state: &Rc<RefCell<WritableInner>>,
    reason: JsValue,
) -> EcmaResult<JsValue> {
    let (doc_id, sink, abort_fn) = {
        let mut s = state
            .try_borrow_mut()
            .map_err(|_| type_error("WritableStream busy"))?;
        s.aborted = true;
        (s.doc_id, s.sink, s.abort_fn)
    };
    if let Some(f) = abort_fn {
        let _ = call_in_doc(vm, doc_id, f, sink, &[reason])?;
    }
    make_resolved_promise(vm, js_undef())
}

fn writable_get_writer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = get_this_data::<WritableData>(vm, this)
        .ok_or_else(|| type_error("invalid WritableStream"))?
        .0
        .clone();
    let (ready_p, closed_p) = {
        let mut s = state
            .try_borrow_mut()
            .map_err(|_| type_error("WritableStream busy"))?;
        if s.locked {
            return Err(type_error("WritableStream is already locked"));
        }
        s.locked = true;
        (s.ready_promise, s.closed_promise)
    };
    let writer = install_host_data_object(
        vm,
        vm.object_proto(),
        WriterData {
            stream: state,
            released: Rc::new(RefCell::new(false)),
        },
    )?;
    if let Some(p) = ready_p {
        define_readonly_prop(vm, writer, "ready", JsValue::from_handle(p))?;
    }
    if let Some(p) = closed_p {
        define_readonly_prop(vm, writer, "closed", JsValue::from_handle(p))?;
    }
    define_accessor(
        vm,
        writer,
        "desiredSize",
        Some(Box::new(|vm, this, _| {
            let d = get_this_data::<WriterData>(vm, this)
                .ok_or_else(|| type_error("invalid writer"))?;
            let s = d
                .stream
                .try_borrow()
                .map_err(|_| type_error("WritableStream busy"))?;
            Ok(if s.aborted {
                js_null()
            } else if s.closed {
                js_num(0.0)
            } else {
                js_num(s.high_water_mark)
            })
        })),
        None,
    )?;
    attach_writer_methods(vm, writer)?;
    Ok(JsValue::from_handle(writer))
}

fn attach_writer_methods(vm: &mut Vm, writer: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        writer,
        "write",
        Box::new(|vm, this, args| {
            let s = get_this_data::<WriterData>(vm, this)
                .ok_or_else(|| type_error("invalid writer"))?
                .stream
                .clone();
            write_into_writable(vm, &s, arg(args, 0))?;
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    define_method(
        vm,
        writer,
        "close",
        Box::new(|vm, this, _| {
            let s = get_this_data::<WriterData>(vm, this)
                .ok_or_else(|| type_error("invalid writer"))?
                .stream
                .clone();
            close_writable(vm, &s)?;
            make_resolved_promise(vm, js_undef())
        }),
    )?;
    define_method(
        vm,
        writer,
        "abort",
        Box::new(|vm, this, args| {
            let s = get_this_data::<WriterData>(vm, this)
                .ok_or_else(|| type_error("invalid writer"))?
                .stream
                .clone();
            abort_writable(vm, &s, arg(args, 0))
        }),
    )?;
    define_method(
        vm,
        writer,
        "releaseLock",
        Box::new(|vm, this, _| {
            let (s, rel) = {
                let d = get_this_data::<WriterData>(vm, this)
                    .ok_or_else(|| type_error("invalid writer"))?;
                (Rc::clone(&d.stream), Rc::clone(&d.released))
            };
            if let Ok(mut f) = rel.try_borrow_mut() {
                *f = true;
            }
            if let Ok(mut st) = s.try_borrow_mut() {
                st.locked = false;
            }
            Ok(js_undef())
        }),
    )?;
    Ok(())
}
