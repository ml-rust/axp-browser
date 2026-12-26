//! `XMLHttpRequestUpload` allocation and `ProgressEvent` dispatch helpers.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, define_readonly_prop, get_prop, js_bool, js_null, js_num, js_str, set_prop,
};
use crate::js::events_plain::{dispatch_plain_listeners, has_plain_listeners};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::idl_core_ctors::core_iface_proto;
use crate::js::iframe_lifecycle::call_in_doc;

const UPLOAD_HANDLER_PROPS: &[&str] = &[
    "onloadstart",
    "onprogress",
    "onabort",
    "onerror",
    "onload",
    "ontimeout",
    "onloadend",
];

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.cell(handle),
            Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
        )
    })
}

/// Allocate an `XMLHttpRequestUpload` instance inheriting from `XMLHttpRequestUpload.prototype`.
pub(crate) fn alloc_xhr_upload(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "XMLHttpRequestUpload")
        .or_else(|| core_iface_proto(vm, "XMLHttpRequestEventTarget"))
        .or_else(|| {
            crate::js::element::dom_prototypes(vm)
                .map(|p| p.event_target_proto)
                .or_else(|| core_iface_proto(vm, "EventTarget"))
        })
        .or_else(|| vm.object_proto());
    let obj = vm.heap.alloc_object(proto)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(obj));
    let res = (|| -> EcmaResult<()> {
        for &prop in UPLOAD_HANDLER_PROPS {
            set_prop(vm, obj, prop, js_null())?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(obj)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_upload_progress_event(
    vm: &mut Vm,
    upload_handle: Handle,
    doc_id: Option<u32>,
    prop_name: &str,
    event_type: &str,
    length_computable: bool,
    loaded: usize,
    total: usize,
) -> EcmaResult<()> {
    let handler = get_prop(vm, upload_handle, prop_name)?;
    let prop_cb = is_callable(vm, handler).then_some(handler);
    let has_listeners = has_plain_listeners(vm, upload_handle, event_type);
    if prop_cb.is_none() && !has_listeners {
        return Ok(());
    }
    let mark = save_gc_roots(vm);
    let receiver = JsValue::from_handle(upload_handle);
    push_gc_root(vm, receiver);
    if let Some(cb) = prop_cb {
        push_gc_root(vm, cb);
    }
    let res = (|| -> EcmaResult<()> {
        let event_obj = alloc_object(vm)?;
        if let Some(pe_proto) = core_iface_proto(vm, "ProgressEvent")
            && let Some(mut obj) = vm.heap.obj_mut(event_obj)
        {
            obj.set_proto(Some(pe_proto));
        }
        let ev_val = JsValue::from_handle(event_obj);
        push_gc_root(vm, ev_val);
        let ev_type = js_str(vm, event_type)?;
        define_readonly_prop(vm, event_obj, "type", ev_type)?;
        define_readonly_prop(vm, event_obj, "target", receiver)?;
        define_readonly_prop(vm, event_obj, "currentTarget", receiver)?;
        define_readonly_prop(vm, event_obj, "bubbles", js_bool(false))?;
        define_readonly_prop(vm, event_obj, "cancelable", js_bool(false))?;
        define_readonly_prop(
            vm,
            event_obj,
            "lengthComputable",
            js_bool(length_computable),
        )?;
        define_readonly_prop(vm, event_obj, "loaded", js_num(loaded as f64))?;
        define_readonly_prop(vm, event_obj, "total", js_num(total as f64))?;
        if let Some(callback) = prop_cb {
            let _ = call_in_doc(vm, doc_id, callback, receiver, &[ev_val])?;
        }
        if has_listeners {
            dispatch_plain_listeners(vm, upload_handle, event_type, event_obj)?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

pub(crate) fn finish_upload_success(
    vm: &mut Vm,
    upload_handle: Option<Handle>,
    doc_id: Option<u32>,
    total: usize,
) -> EcmaResult<()> {
    let Some(h) = upload_handle else {
        return Ok(());
    };
    dispatch_upload_progress_event(vm, h, doc_id, "onprogress", "progress", true, total, total)?;
    dispatch_upload_progress_event(vm, h, doc_id, "onload", "load", true, total, total)?;
    dispatch_upload_progress_event(vm, h, doc_id, "onloadend", "loadend", true, total, total)
}

pub(crate) fn finish_upload_failure(
    vm: &mut Vm,
    upload_handle: Option<Handle>,
    doc_id: Option<u32>,
    prop_name: &str,
    event_type: &str,
) -> EcmaResult<()> {
    let Some(h) = upload_handle else {
        return Ok(());
    };
    dispatch_upload_progress_event(vm, h, doc_id, prop_name, event_type, false, 0, 0)?;
    dispatch_upload_progress_event(vm, h, doc_id, "onloadend", "loadend", false, 0, 0)
}

pub(crate) fn dispatch_upload_start(
    vm: &mut Vm,
    upload_handle: Option<Handle>,
    doc_id: Option<u32>,
    total: usize,
) -> EcmaResult<()> {
    let Some(h) = upload_handle else {
        return Ok(());
    };
    dispatch_upload_progress_event(vm, h, doc_id, "onloadstart", "loadstart", true, 0, total)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{
        FetchCacheMap, FrameJsRealm, JsFetchResponse, JsLimits, eval_script_on_dom_with_fetch,
    };

    fn text_by_id(dom: &crate::dom::SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id")
            .slot_index;
        dom.text_content(slot)
    }

    #[test]
    fn xhr_upload_instance_identity_inheritance_and_illegal_ctor() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var x = new XMLHttpRequest();
            var u1 = x.upload;
            var u2 = x.upload;
            var ctorErr = 'ok';
            try {
                new XMLHttpRequestUpload();
            } catch (e) {
                ctorErr = e.name;
            }
            var x2 = new XMLHttpRequest();
            document.getElementById('out').textContent = [
                u1 instanceof XMLHttpRequestUpload,
                u1 instanceof XMLHttpRequestEventTarget,
                u1 instanceof EventTarget,
                u1 === u2,
                u1 !== x2.upload,
                Object.getPrototypeOf(XMLHttpRequestUpload.prototype) === XMLHttpRequestEventTarget.prototype,
                XMLHttpRequestUpload.prototype[Symbol.toStringTag],
                XMLHttpRequestUpload.length,
                ctorErr
            ].join('|');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "true|true|true|true|true|true|XMLHttpRequestUpload|0|TypeError"
        );
    }

    #[test]
    fn xhr_upload_post_fires_progress_events_via_handlers_and_listeners() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let script = r#"
            var log = [];
            var x = new XMLHttpRequest();
            var body = "hello=world";
            x.open("POST", "/upload");
            x.upload.onloadstart = function(e) {
                log.push("p:" + e.type + ":" + e.loaded + "/" + e.total + ":" + e.lengthComputable);
            };
            x.upload.onprogress = function(e) {
                log.push("p:" + e.type + ":" + e.loaded + "/" + e.total + ":" + e.lengthComputable);
            };
            x.upload.onload = function(e) {
                log.push("p:" + e.type + ":" + e.loaded + "/" + e.total);
            };
            x.upload.onloadend = function(e) {
                log.push("p:" + e.type + ":" + e.loaded + "/" + e.total);
            };
            x.upload.addEventListener("loadstart", function(e) {
                log.push("l:" + e.type + ":" + e.loaded + "/" + e.total);
            });
            x.upload.addEventListener("progress", function(e) {
                log.push("l:" + e.type + ":" + e.loaded + "/" + e.total);
            });
            x.upload.addEventListener("load", function(e) {
                log.push("l:" + e.type + ":" + e.loaded + "/" + e.total);
            });
            x.upload.addEventListener("loadend", function(e) {
                log.push("l:" + e.type + ":" + e.loaded + "/" + e.total);
            });
            x.onload = function() {
                log.push("xhr:load");
                document.getElementById("out").textContent = log.join("|");
            };
            x.send(body);
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval post upload script");
        let pf = outcome
            .pending_fetches
            .iter()
            .find(|p| p.url == "https://example.test/upload")
            .expect("pending upload fetch");
        cache.insert_by_id(
            pf.request_id,
            JsFetchResponse {
                status: 200,
                url: pf.url.clone(),
                headers: Vec::new(),
                body_bytes: std::sync::Arc::new(b"ok".to_vec()),
                timed_out: false,
            },
        );
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "p:loadstart:0/11:true|l:loadstart:0/11|p:progress:11/11:true|l:progress:11/11|p:load:11/11|l:load:11/11|p:loadend:11/11|l:loadend:11/11|xhr:load"
        );
    }

    #[test]
    fn xhr_upload_get_without_body_does_not_fire_upload_events() {
        let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let script = r#"
            var uploadEvents = [];
            var x = new XMLHttpRequest();
            x.open("GET", "/no-body");
            ["loadstart", "progress", "load", "loadend", "error", "abort", "timeout"].forEach(function(t) {
                x.upload.addEventListener(t, function() { uploadEvents.push(t); });
            });
            x.onload = function() {
                document.getElementById("out").textContent = "count=" + uploadEvents.length;
            };
            x.send();
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval get script");
        let pf = outcome
            .pending_fetches
            .iter()
            .find(|p| p.url == "https://example.test/no-body")
            .expect("pending get fetch");
        cache.insert_by_id(
            pf.request_id,
            JsFetchResponse {
                status: 200,
                url: pf.url.clone(),
                headers: Vec::new(),
                body_bytes: std::sync::Arc::new(b"ok".to_vec()),
                timed_out: false,
            },
        );
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "count=0");
    }

    #[test]
    fn xhr_upload_abort_and_error_fire_expected_events() {
        let html = r#"<!doctype html><html><body>
            <div id="aborted">init</div>
            <div id="errored">init</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = FetchCacheMap::default();
        let script = r#"
            var abortLog = [];
            var xa = new XMLHttpRequest();
            xa.open("POST", "/abort-me");
            xa.upload.onabort = function(e) { abortLog.push("p:" + e.type); };
            xa.upload.addEventListener("abort", function(e) { abortLog.push("l:" + e.type); });
            xa.upload.onloadend = function(e) { abortLog.push("p:" + e.type); };
            xa.upload.addEventListener("loadend", function(e) { abortLog.push("l:" + e.type); });
            xa.send("payload");
            xa.abort();
            document.getElementById("aborted").textContent = abortLog.join("|");

            var errLog = [];
            var xe = new XMLHttpRequest();
            xe.open("POST", "/fail-me");
            xe.upload.onerror = function(e) { errLog.push("p:" + e.type); };
            xe.upload.addEventListener("error", function(e) { errLog.push("l:" + e.type); });
            xe.upload.onloadend = function(e) { errLog.push("p:" + e.type); };
            xe.upload.addEventListener("loadend", function(e) { errLog.push("l:" + e.type); });
            xe.onerror = function() {
                errLog.push("xhr:error");
                document.getElementById("errored").textContent = errLog.join("|");
            };
            xe.send("payload");
        "#;
        let mut realm = FrameJsRealm::new(1);
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval abort/error upload script");
        let pf = outcome
            .pending_fetches
            .iter()
            .find(|p| p.url == "https://example.test/fail-me")
            .expect("pending fail fetch");
        cache.insert_by_id(
            pf.request_id,
            JsFetchResponse {
                status: 0,
                url: pf.url.clone(),
                headers: Vec::new(),
                body_bytes: std::sync::Arc::new(Vec::new()),
                timed_out: false,
            },
        );
        let (_tick, err) = realm.tick_frame(
            &mut dom,
            0,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "aborted"),
            "p:abort|l:abort|p:loadend|l:loadend"
        );
        assert_eq!(
            text_by_id(&dom, "errored"),
            "p:error|l:error|p:loadend|l:loadend|xhr:error"
        );
    }
}
