//! Frame-scoped `Promise.prototype.then` wrapper for spec-compliant cross-frame microtask batching.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, arg_f64, get_vm_data, js_num, js_undef, pin_internal_gc_root, set_vm_data, type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_globals::{enter_child_frame_globals, restore_window_globals};
use crate::js::iframe_lifecycle::is_callable;

const WRAP_FACTORY_SRC: &str = "(function(callInFrame) { return function(docId, fn) { return function(v) { return callInFrame(docId, fn, v); }; }; })";

#[derive(Clone, Copy)]
struct FramePromiseHooks {
    orig_then: JsValue,
    wrap_factory: JsValue,
}

/// Install the stateless frame-aware `Promise.prototype.then` wrapper on `vm`.
///
/// Must run before `snapshot_pristine_prototypes(vm)` so iframe teardown restores
/// this wrapper as the pristine `Promise.prototype.then`.
pub(crate) fn install_frame_promise_then_wrapper(vm: &mut Vm) -> EcmaResult<()> {
    let Some(promise_ctor) = vm.get_global("Promise") else {
        return Ok(());
    };
    if promise_ctor.as_handle().is_none() {
        return Ok(());
    }
    let promise_proto = vm.get_property(promise_ctor, "prototype")?;
    if promise_proto.as_handle().is_none() {
        return Ok(());
    }
    let orig_then = vm.get_property(promise_proto, "then")?;
    if !is_callable(orig_then) {
        return Ok(());
    }

    let call_in_frame = vm.alloc_stateless_method(builtin_call_in_frame)?;
    if let Some(h) = call_in_frame.as_handle() {
        pin_internal_gc_root(vm, h);
    }

    let make_wrap_factory = vm.eval_source(WRAP_FACTORY_SRC)?;
    let wrap_factory = vm.call_value(make_wrap_factory, js_undef(), &[call_in_frame])?;
    if let Some(h) = orig_then.as_handle() {
        pin_internal_gc_root(vm, h);
    }
    if let Some(h) = wrap_factory.as_handle() {
        pin_internal_gc_root(vm, h);
    }
    set_vm_data(
        vm,
        FramePromiseHooks {
            orig_then,
            wrap_factory,
        },
    );

    let wrapped_then = vm.alloc_stateless_method(frame_aware_promise_then)?;
    vm.set_property(promise_proto, "then", wrapped_then)?;
    Ok(())
}

fn builtin_call_in_frame(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(doc_id) = arg_f64(vm, args, 0)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u32)
    else {
        return Ok(js_undef());
    };
    let cb = arg(args, 1);
    let val = arg(args, 2);
    if !is_callable(cb) {
        return Ok(js_undef());
    }
    if with_bridge(vm, |s| s.active_doc)? == Some(doc_id) {
        return vm.call_value(cb, js_undef(), &[val]);
    }
    let Some(frame_gen) = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
    else {
        return Ok(js_undef());
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, cb);
    push_gc_root(vm, val);
    let enter = enter_child_frame_globals(vm, doc_id, frame_gen);
    let res = match enter {
        Ok((_, _, saved)) => {
            let call_res = vm.call_value(cb, js_undef(), &[val]);
            restore_window_globals(vm, saved);
            call_res
        }
        Err(err) => Err(err),
    };
    restore_gc_roots(vm, mark);
    res
}

fn frame_aware_promise_then(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(hooks) = get_vm_data::<FramePromiseHooks>(vm).copied() else {
        return Err(type_error("Promise.prototype.then hooks not initialized"));
    };
    let Some(doc_id) = with_bridge(vm, |s| s.active_doc)? else {
        return vm.call_value(hooks.orig_then, this, args);
    };
    let on_fulfilled = args.first().copied().unwrap_or_else(js_undef);
    let on_rejected = args.get(1).copied().unwrap_or_else(js_undef);
    let wrap_f = is_callable(on_fulfilled);
    let wrap_r = is_callable(on_rejected);
    if !wrap_f && !wrap_r {
        return vm.call_value(hooks.orig_then, this, args);
    }

    let mark = save_gc_roots(vm);
    push_gc_root(vm, this);
    push_gc_root(vm, on_fulfilled);
    push_gc_root(vm, on_rejected);
    let res = (|| -> EcmaResult<JsValue> {
        let doc_val = js_num(f64::from(doc_id));
        let wrapped_f = if wrap_f {
            let wf = vm.call_value(hooks.wrap_factory, js_undef(), &[doc_val, on_fulfilled])?;
            push_gc_root(vm, wf);
            wf
        } else {
            on_fulfilled
        };
        let wrapped_r = if wrap_r {
            let wr = vm.call_value(hooks.wrap_factory, js_undef(), &[doc_val, on_rejected])?;
            push_gc_root(vm, wr);
            wr
        } else {
            on_rejected
        };
        vm.call_value(hooks.orig_then, this, &[wrapped_f, wrapped_r])
    })();
    restore_gc_roots(vm, mark);
    res
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn cross_frame_dispatch_batches_microtasks_and_preserves_child_globals() {
        let mut dom = parse_html_chunked(
            r#"<html><body><iframe id="f"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var log = [];
            var frame = document.getElementById('f');
            var cw = frame.contentWindow;
            var cd = frame.contentDocument;
            cw.FRAME_TAG = 'child-1';
            var btn = cd.createElement('button');
            cd.body.appendChild(btn);
            btn.addEventListener('click', function() {
                log.push('click:' + window.FRAME_TAG + ':' + (document === cd));
                Promise.resolve('ok').then(function(v) {
                    log.push('then:' + v + ':' + window.FRAME_TAG + ':' + (document === cd));
                });
                Promise.reject('err').catch(function(e) {
                    log.push('catch:' + e + ':' + window.FRAME_TAG + ':' + (document === cd));
                }).finally(function() {
                    log.push('finally:' + window.FRAME_TAG + ':' + (document === cd));
                });
            });
            btn.click();
            log.push('after-click:' + (typeof window.FRAME_TAG));
            Promise.resolve().then(function() {
                log.push('parent-then:' + (document !== cd));
            }).then(function() {
                document.getElementById('out').textContent = log.join('|');
            });
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "click:child-1:true|after-click:undefined|then:ok:child-1:true|catch:err:child-1:true|parent-then:true|finally:child-1:true"
        );
    }

    #[test]
    fn torn_down_iframe_skips_queued_promise_callbacks_and_preserves_wrapper() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var log = [];
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            var b1 = f1.contentDocument.createElement('button');
            f1.contentDocument.body.appendChild(b1);
            b1.addEventListener('click', function() {
                Promise.resolve('stale').then(function(v) {
                    log.push('f1:' + v);
                });
            });
            b1.click();
            host.removeChild(f1);

            var f2 = document.createElement('iframe');
            host.appendChild(f2);
            f2.contentWindow.TAG = 'f2-live';
            var b2 = f2.contentDocument.createElement('button');
            f2.contentDocument.body.appendChild(b2);
            b2.addEventListener('click', function() {
                Promise.resolve('ok').then(function(v) {
                    log.push('f2:' + v + ':' + window.TAG);
                });
            });
            b2.click();
            Promise.resolve().then(function() {
                document.getElementById('out').textContent = log.join('|');
            });
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "f2:ok:f2-live");
    }

    #[test]
    fn noop_dom_writes_do_not_bump_mutation_epoch() {
        let mut dom = parse_html_chunked(
            r#"<html><body><input id="cb" class="a b" data-k="v" checked /></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                "var el = document.getElementById('cb');",
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("init");
        let epoch_before = dom.mutation_epoch();
        let noop_script = r#"
            el.setAttribute('data-k', 'v');
            el.setAttributeNS(null, 'data-k', 'v');
            el.removeAttribute('nonexistent');
            el.checked = true;
            el.classList.add('a');
            el.classList.remove('z');
            el.classList.toggle('a', true);
            el.classList.toggle('z', false);
        "#;
        realm
            .eval_script(
                &mut dom,
                noop_script,
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("noop writes");
        assert_eq!(dom.mutation_epoch(), epoch_before);

        realm
            .eval_script(
                &mut dom,
                "el.setAttribute('data-k', 'v2');",
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("real write");
        assert!(dom.mutation_epoch() > epoch_before);
    }
}
