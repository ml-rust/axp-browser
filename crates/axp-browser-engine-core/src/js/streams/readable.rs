use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use ecmar::heap::{HeapObject, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, arg, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, install_host_data_object, js_bool, js_null, js_num, js_undef,
    make_pending_promise, make_rejected_promise, make_resolved_promise, make_type_error_obj,
    type_error,
};
use crate::js::fetch_response::alloc_uint8_array;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

use super::helpers::{extract_bytes_opt, make_read_result, read_hwm, read_opt_fn};
use super::writable::{WritableData, close_writable, write_into_writable};

/// Shared internal state backing a `ReadableStream`.
#[derive(Default)]
pub(crate) struct ReadableInner {
    doc_id: Option<u32>,
    queue: VecDeque<JsValue>,
    closed: bool,
    errored: Option<JsValue>,
    locked: bool,
    disturbed: bool,
    pending_reads: VecDeque<(JsValue, JsValue)>,
    pull_fn: Option<JsValue>,
    cancel_fn: Option<JsValue>,
    controller_handle: Option<Handle>,
    stream_handle: Option<Handle>,
    closed_promise: Option<Handle>,
    closed_resolve: Option<JsValue>,
    closed_reject: Option<JsValue>,
    high_water_mark: f64,
    tee_branches: Vec<Rc<RefCell<ReadableInner>>>,
}

impl ReadableInner {
    /// Returns `true` once a reader has locked or disturbed this stream.
    pub(crate) fn is_used(&self) -> bool {
        self.locked || self.disturbed
    }

    /// Trace all JS values and handles retained by this stream state.
    pub(crate) fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for v in &self.queue {
            visitor(*v);
        }
        for (res, rej) in &self.pending_reads {
            visitor(*res);
            visitor(*rej);
        }
        for v in [
            self.errored,
            self.pull_fn,
            self.cancel_fn,
            self.closed_resolve,
            self.closed_reject,
        ]
        .into_iter()
        .flatten()
        {
            visitor(v);
        }
        if let Some(h) = self.controller_handle {
            visitor(JsValue::from_handle(h));
        }
        if let Some(h) = self.stream_handle {
            visitor(JsValue::from_handle(h));
        }
        if let Some(h) = self.closed_promise {
            visitor(JsValue::from_handle(h));
        }
        for branch in &self.tee_branches {
            if let Ok(inner) = branch.try_borrow() {
                inner.trace(visitor);
            }
        }
    }
}

#[derive(Clone)]
struct ReadableData(Rc<RefCell<ReadableInner>>);

impl HostData for ReadableData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(inner) = self.0.try_borrow() {
            inner.trace(visitor);
        }
    }
}

#[derive(Clone)]
struct ReadableReaderData {
    stream: Rc<RefCell<ReadableInner>>,
    released: Rc<RefCell<bool>>,
    is_byob: bool,
}

impl HostData for ReadableReaderData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(inner) = self.stream.try_borrow() {
            inner.trace(visitor);
        }
    }
}

/// Record a GC write barrier on the `ReadableStream` / controller objects owning `state`
/// so `ecmar`'s sticky-mark minor GC re-traces `ReadableInner` after `RefCell` mutation.
fn barrier_readable_inner(vm: &mut Vm, state: &Rc<RefCell<ReadableInner>>) {
    let handles = state
        .try_borrow()
        .ok()
        .map(|s| (s.controller_handle, s.stream_handle));
    if let Some((ctrl, stream)) = handles {
        if let Some(h) = ctrl {
            let _ = vm.host_data_mut::<ReadableData>(h);
        }
        if let Some(h) = stream {
            let _ = vm.host_data_mut::<ReadableData>(h);
        }
    }
}

/// Push `chunk` into a `ReadableStream` backing state, resolving any pending read immediately.
pub(crate) fn enqueue_into_inner(
    vm: &mut Vm,
    state: &Rc<RefCell<ReadableInner>>,
    chunk: JsValue,
) -> EcmaResult<()> {
    let (pending, branches) = {
        let mut inner = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        if inner.closed || inner.errored.is_some() {
            return Err(type_error("Cannot enqueue into closed or errored stream"));
        }
        let pending = inner.pending_reads.pop_front();
        if pending.is_none() {
            inner.queue.push_back(chunk);
        }
        (pending, inner.tee_branches.clone())
    };
    if pending.is_none() {
        barrier_readable_inner(vm, state);
    }
    let mark = save_gc_roots(vm);
    if let Some((resolve, reject)) = pending {
        push_gc_root(vm, resolve);
        push_gc_root(vm, reject);
        push_gc_root(vm, chunk);
        let call_res = (|| {
            let res = make_read_result(vm, chunk, false)?;
            let _ = vm.call_value(resolve, js_undef(), &[res])?;
            Ok(())
        })();
        if let Err(err) = call_res {
            restore_gc_roots(vm, mark);
            return Err(err);
        }
    }
    if !branches.is_empty() {
        push_gc_root(vm, chunk);
        for branch in branches {
            let _ = enqueue_into_inner(vm, &branch, chunk);
        }
    }
    restore_gc_roots(vm, mark);
    Ok(())
}

/// Close a `ReadableStream` backing state and settle pending reads and the `closed` promise.
pub(crate) fn close_readable_inner(
    vm: &mut Vm,
    state: &Rc<RefCell<ReadableInner>>,
) -> EcmaResult<()> {
    let (pending, closed_res, branches) = {
        let mut inner = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        if inner.closed || inner.errored.is_some() {
            return Ok(());
        }
        inner.closed = true;
        inner.closed_reject = None;
        (
            inner.pending_reads.drain(..).collect::<Vec<_>>(),
            inner.closed_resolve.take(),
            inner.tee_branches.clone(),
        )
    };
    let mark = save_gc_roots(vm);
    for &(resolve, reject) in &pending {
        push_gc_root(vm, resolve);
        push_gc_root(vm, reject);
    }
    if let Some(resolve) = closed_res {
        push_gc_root(vm, resolve);
    }
    let call_res = (|| -> EcmaResult<()> {
        for (resolve, _) in pending {
            let res = make_read_result(vm, js_undef(), true)?;
            let _ = vm.call_value(resolve, js_undef(), &[res])?;
        }
        if let Some(resolve) = closed_res {
            let _ = vm.call_value(resolve, js_undef(), &[js_undef()])?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    call_res?;
    for branch in branches {
        let _ = close_readable_inner(vm, &branch);
    }
    Ok(())
}

fn error_readable_inner(
    vm: &mut Vm,
    state: &Rc<RefCell<ReadableInner>>,
    reason: JsValue,
) -> EcmaResult<()> {
    let (pending, closed_rej, branches) = {
        let mut inner = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        if inner.closed || inner.errored.is_some() {
            return Ok(());
        }
        inner.errored = Some(reason);
        inner.queue.clear();
        inner.closed_resolve = None;
        (
            inner.pending_reads.drain(..).collect::<Vec<_>>(),
            inner.closed_reject.take(),
            inner.tee_branches.clone(),
        )
    };
    barrier_readable_inner(vm, state);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, reason);
    for &(resolve, reject) in &pending {
        push_gc_root(vm, resolve);
        push_gc_root(vm, reject);
    }
    if let Some(reject) = closed_rej {
        push_gc_root(vm, reject);
    }
    let call_res = (|| -> EcmaResult<()> {
        for (_, reject) in pending {
            let _ = vm.call_value(reject, js_undef(), &[reason])?;
        }
        if let Some(reject) = closed_rej {
            let _ = vm.call_value(reject, js_undef(), &[reason])?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    call_res?;
    for branch in branches {
        let _ = error_readable_inner(vm, &branch, reason);
    }
    Ok(())
}

pub(super) fn build_readable_controller(
    vm: &mut Vm,
    state: Rc<RefCell<ReadableInner>>,
) -> EcmaResult<Handle> {
    let ctrl = install_host_data_object(vm, vm.object_proto(), ReadableData(state))?;
    define_method(vm, ctrl, "enqueue", Box::new(readable_ctrl_enqueue))?;
    define_method(vm, ctrl, "close", Box::new(readable_ctrl_close))?;
    define_method(vm, ctrl, "error", Box::new(readable_ctrl_error))?;
    define_accessor(
        vm,
        ctrl,
        "desiredSize",
        Some(Box::new(readable_ctrl_desired_size)),
        None,
    )?;
    Ok(ctrl)
}

/// Construct a JS `ReadableStream` object backed by `state`.
pub(crate) fn build_readable_stream_obj(
    vm: &mut Vm,
    state: Rc<RefCell<ReadableInner>>,
) -> EcmaResult<Handle> {
    let (closed_p, closed_res, closed_rej) = make_pending_promise(vm)?;
    if let Ok(mut inner) = state.try_borrow_mut() {
        inner.closed_promise = Some(closed_p);
        inner.closed_resolve = Some(closed_res);
        inner.closed_reject = Some(closed_rej);
    }
    let proto = super::helpers::readable_stream_proto(vm);
    let obj = install_host_data_object(vm, proto, ReadableData(Rc::clone(&state)))?;
    if let Ok(mut inner) = state.try_borrow_mut() {
        inner.stream_handle = Some(obj);
    }
    define_accessor(
        vm,
        obj,
        "locked",
        Some(Box::new(|vm, this, _| {
            let locked = get_this_data::<ReadableData>(vm, this)
                .ok_or_else(|| type_error("invalid ReadableStream"))?
                .0
                .try_borrow()
                .is_ok_and(|s| s.locked);
            Ok(js_bool(locked))
        })),
        None,
    )?;
    define_method(vm, obj, "getReader", Box::new(readable_get_reader))?;
    define_method(vm, obj, "cancel", Box::new(readable_cancel))?;
    define_method(vm, obj, "pipeTo", Box::new(readable_pipe_to))?;
    define_method(vm, obj, "pipeThrough", Box::new(readable_pipe_through))?;
    define_method(vm, obj, "tee", Box::new(readable_tee))?;
    Ok(obj)
}

/// Return whether `stream` is currently locked by a reader or has been read/disturbed.
pub(crate) fn is_readable_stream_used(vm: &Vm, stream: Handle) -> bool {
    vm.host_data::<ReadableData>(stream)
        .and_then(|d| d.0.try_borrow().ok())
        .is_some_and(|s| s.locked || s.disturbed)
}

/// Construct a `ReadableStream` that yields `bytes` as one `Uint8Array` chunk and closes.
pub(crate) fn make_byte_readable_stream(vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
    let state = Rc::new(RefCell::new(ReadableInner {
        high_water_mark: 1.0,
        ..ReadableInner::default()
    }));
    let stream = build_readable_stream_obj(vm, Rc::clone(&state))?;
    let ta = alloc_uint8_array(vm, bytes)?;
    enqueue_into_inner(vm, &state, JsValue::from_handle(ta))?;
    close_readable_inner(vm, &state)?;
    Ok(stream)
}

pub(super) fn readable_stream_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let source = arg(args, 0).as_handle();
    let state = Rc::new(RefCell::new(ReadableInner {
        doc_id,
        pull_fn: read_opt_fn(vm, source, "pull"),
        cancel_fn: read_opt_fn(vm, source, "cancel"),
        high_water_mark: read_hwm(vm, arg(args, 1)),
        ..ReadableInner::default()
    }));
    let ctrl = build_readable_controller(vm, Rc::clone(&state))?;
    if let Ok(mut inner) = state.try_borrow_mut() {
        inner.controller_handle = Some(ctrl);
    }
    let obj = build_readable_stream_obj(vm, state)?;
    if let Some(start_fn) = read_opt_fn(vm, source, "start") {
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

fn readable_ctrl_enqueue(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid controller"))?
        .0
        .clone();
    enqueue_into_inner(vm, &s, arg(args, 0))?;
    Ok(js_undef())
}

pub(super) fn readable_ctrl_close(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let s = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid controller"))?
        .0
        .clone();
    close_readable_inner(vm, &s)?;
    Ok(js_undef())
}

fn readable_ctrl_error(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid controller"))?
        .0
        .clone();
    error_readable_inner(vm, &s, arg(args, 0))?;
    Ok(js_undef())
}

fn readable_ctrl_desired_size(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let s =
        get_this_data::<ReadableData>(vm, this).ok_or_else(|| type_error("invalid controller"))?;
    let inner =
        s.0.try_borrow()
            .map_err(|_| type_error("ReadableStream busy"))?;
    if inner.errored.is_some() {
        return Ok(js_null());
    }
    if inner.closed {
        return Ok(js_num(0.0));
    }
    Ok(js_num(inner.high_water_mark - inner.queue.len() as f64))
}

fn readable_get_reader(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let is_byob = arg(args, 0)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "mode").ok())
        .is_some_and(|v| vm.format_value(v) == "byob");
    let state = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid ReadableStream"))?
        .0
        .clone();
    let closed_p = {
        let mut inner = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        if inner.locked {
            return Err(type_error("ReadableStream is already locked"));
        }
        inner.locked = true;
        inner.disturbed = true;
        inner.closed_promise
    };
    let reader = install_host_data_object(
        vm,
        vm.object_proto(),
        ReadableReaderData {
            stream: state,
            released: Rc::new(RefCell::new(false)),
            is_byob,
        },
    )?;
    if let Some(p) = closed_p {
        define_readonly_prop(vm, reader, "closed", JsValue::from_handle(p))?;
    }
    define_method(vm, reader, "read", Box::new(reader_read))?;
    define_method(vm, reader, "releaseLock", Box::new(reader_release_lock))?;
    define_method(vm, reader, "cancel", Box::new(reader_cancel))?;
    Ok(JsValue::from_handle(reader))
}

fn reader_read(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (state, released, is_byob) = {
        let d = get_this_data::<ReadableReaderData>(vm, this)
            .ok_or_else(|| type_error("invalid reader"))?;
        (Rc::clone(&d.stream), Rc::clone(&d.released), d.is_byob)
    };
    if *released
        .try_borrow()
        .map_err(|_| type_error("reader busy"))?
    {
        let err = make_type_error_obj(vm, "Reader lock has been released")?;
        return make_rejected_promise(vm, err);
    }
    let pull_pair = state.try_borrow().ok().and_then(|s| {
        (s.queue.is_empty() && !s.closed && s.errored.is_none())
            .then(|| s.pull_fn.zip(s.controller_handle).map(|p| (s.doc_id, p)))
            .flatten()
    });
    if let Some((doc_id, (pull_fn, ctrl))) = pull_pair {
        let _ = call_in_doc(
            vm,
            doc_id,
            pull_fn,
            js_undef(),
            &[JsValue::from_handle(ctrl)],
        )?;
    }
    let (front, closed, errored) = {
        let mut s = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        (s.queue.pop_front(), s.closed, s.errored)
    };
    if let Some(chunk) = front {
        let value = if is_byob {
            copy_into_byob(vm, chunk, arg(args, 0))?
        } else {
            chunk
        };
        let res = make_read_result(vm, value, false)?;
        return make_resolved_promise(vm, res);
    }
    if let Some(reason) = errored {
        return make_rejected_promise(vm, reason);
    }
    if closed {
        let res = make_read_result(vm, js_undef(), true)?;
        return make_resolved_promise(vm, res);
    }
    let (promise, resolve, reject) = make_pending_promise(vm)?;
    if let Ok(mut s) = state.try_borrow_mut() {
        s.pending_reads.push_back((resolve, reject));
    }
    if let Some(reader_h) = this.as_handle() {
        let _ = vm.host_data_mut::<ReadableReaderData>(reader_h);
    }
    barrier_readable_inner(vm, &state);
    Ok(JsValue::from_handle(promise))
}

fn copy_into_byob(vm: &mut Vm, chunk: JsValue, view: JsValue) -> EcmaResult<JsValue> {
    let (Some(vh), Some(src)) = (view.as_handle(), extract_bytes_opt(vm, chunk)) else {
        return Ok(chunk);
    };
    let (buffer, byte_offset, length, byte_width) = match vm.heap.typed_array(vh) {
        Some(ta) => (ta.buffer, ta.byte_offset, ta.length, ta.kind.byte_width()),
        None => return Ok(chunk),
    };
    let copy_len = length.saturating_mul(byte_width).min(src.len());
    if let Some(buf) = vm.heap.buffer_bytes_mut(buffer)
        && let Some(dst) = buf.get_mut(byte_offset..byte_offset + copy_len)
    {
        dst.copy_from_slice(&src[..copy_len]);
    }
    Ok(JsValue::from_handle(vm.heap.alloc(
        HeapObject::TypedArray(JsTypedArray {
            kind: TypedArrayKind::Uint8,
            buffer,
            byte_offset,
            length: copy_len,
            auto_length: false,
        }),
    )?))
}

fn reader_release_lock(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (state, released) = {
        let d = get_this_data::<ReadableReaderData>(vm, this)
            .ok_or_else(|| type_error("invalid reader"))?;
        (Rc::clone(&d.stream), Rc::clone(&d.released))
    };
    if let Ok(mut flag) = released.try_borrow_mut() {
        *flag = true;
    }
    if let Ok(mut s) = state.try_borrow_mut() {
        s.locked = false;
    }
    Ok(js_undef())
}

fn reader_cancel(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = get_this_data::<ReadableReaderData>(vm, this)
        .ok_or_else(|| type_error("invalid reader"))?
        .stream
        .clone();
    cancel_readable(vm, &s, arg(args, 0))
}

fn readable_cancel(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let s = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid ReadableStream"))?
        .0
        .clone();
    if s.try_borrow().is_ok_and(|st| st.locked) {
        let err = make_type_error_obj(vm, "Cannot cancel a locked ReadableStream")?;
        return make_rejected_promise(vm, err);
    }
    cancel_readable(vm, &s, arg(args, 0))
}

fn cancel_readable(
    vm: &mut Vm,
    state: &Rc<RefCell<ReadableInner>>,
    reason: JsValue,
) -> EcmaResult<JsValue> {
    if let Some((doc_id, f)) = state
        .try_borrow()
        .ok()
        .and_then(|s| s.cancel_fn.map(|f| (s.doc_id, f)))
    {
        let _ = call_in_doc(vm, doc_id, f, js_undef(), &[reason])?;
    }
    close_readable_inner(vm, state)?;
    make_resolved_promise(vm, js_undef())
}

fn readable_pipe_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let dest_h = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("pipeTo requires WritableStream"))?;
    let prevent_close = arg(args, 1)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "preventClose").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let reader_state = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid ReadableStream"))?
        .0
        .clone();
    let writer_state = vm
        .host_data::<WritableData>(dest_h)
        .ok_or_else(|| type_error("pipeTo requires WritableStream"))?
        .0
        .clone();
    let queued: Vec<JsValue> = reader_state
        .try_borrow_mut()
        .map_err(|_| type_error("ReadableStream busy"))?
        .queue
        .drain(..)
        .collect();
    for chunk in queued {
        write_into_writable(vm, &writer_state, chunk)?;
    }
    if !prevent_close {
        close_writable(vm, &writer_state)?;
    }
    close_readable_inner(vm, &reader_state)?;
    make_resolved_promise(vm, js_undef())
}

fn readable_pipe_through(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("pipeThrough requires object"))?;
    let writable = get_prop(vm, h, "writable")?;
    let readable = get_prop(vm, h, "readable")?;
    let _ = readable_pipe_to(vm, this, &[writable, arg(args, 1)])?;
    Ok(readable)
}

fn readable_tee(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = get_this_data::<ReadableData>(vm, this)
        .ok_or_else(|| type_error("invalid ReadableStream"))?
        .0
        .clone();
    let b1 = Rc::new(RefCell::new(ReadableInner::default()));
    let b2 = Rc::new(RefCell::new(ReadableInner::default()));
    let (snapshot, closed) = {
        let mut s = state
            .try_borrow_mut()
            .map_err(|_| type_error("ReadableStream busy"))?;
        s.tee_branches.push(Rc::clone(&b1));
        s.tee_branches.push(Rc::clone(&b2));
        (s.queue.iter().copied().collect::<Vec<_>>(), s.closed)
    };
    barrier_readable_inner(vm, &state);
    let s1 = build_readable_stream_obj(vm, Rc::clone(&b1))?;
    let s2 = build_readable_stream_obj(vm, Rc::clone(&b2))?;
    for c in snapshot {
        enqueue_into_inner(vm, &b1, c)?;
        enqueue_into_inner(vm, &b2, c)?;
    }
    if closed {
        close_readable_inner(vm, &b1)?;
        close_readable_inner(vm, &b2)?;
    }
    Ok(JsValue::from_handle(alloc_array(
        vm,
        vec![JsValue::from_handle(s1), JsValue::from_handle(s2)],
    )?))
}
