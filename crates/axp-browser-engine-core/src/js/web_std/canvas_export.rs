//! `HTMLCanvasElement.prototype.toDataURL` and `toBlob` implementations.

use std::any::Any;
use std::collections::VecDeque;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::{Canvas2D, encode_base64};
use crate::error::CoreEngineError;
use crate::js::blob::make_blob_object;
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, get_vm_data, install_host_data_object, js_null, js_str, js_undef,
    pin_internal_gc_root, range_error, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::queue_timer_task;

use super::canvas::{
    DEFAULT_CANVAS_HEIGHT, DEFAULT_CANVAS_WIDTH, parse_canvas_dim, with_surface_mut,
};
use super::helpers::is_callable;

struct ToBlobQueueRoot(Handle);

#[derive(Default)]
struct ToBlobQueue {
    pending: VecDeque<(Option<u32>, JsValue, JsValue)>,
}

impl HostData for ToBlobQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, cb, blob) in &self.pending {
            visitor(cb);
            visitor(blob);
        }
    }
}

pub(super) fn evict_doc_to_blob_tasks(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<ToBlobQueueRoot>(vm).map(|r| r.0)
        && let Some(queue) = vm.host_data_mut::<ToBlobQueue>(root)
    {
        queue.pending.retain(|&(d, _, _)| d != Some(doc_id));
    }
}

fn ensure_to_blob_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ToBlobQueueRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, ToBlobQueue::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, ToBlobQueueRoot(holder));
    Ok(holder)
}

fn canvas_dims(vm: &Vm, handle: &ElementHandle) -> EcmaResult<Option<(u32, u32)>> {
    with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("canvas")) {
            return None;
        }
        let width = parse_canvas_dim(node.attr("width"), DEFAULT_CANVAS_WIDTH);
        let height = parse_canvas_dim(node.attr("height"), DEFAULT_CANVAS_HEIGHT);
        Some((width, height))
    })
}

fn normalize_export_mime(vm: &Vm, args: &[JsValue], idx: usize) -> &'static str {
    if arg(args, idx).is_undefined() {
        return "image/png";
    }
    if arg_str(vm, args, idx)
        .trim()
        .eq_ignore_ascii_case("image/jpeg")
    {
        "image/jpeg"
    } else {
        "image/png"
    }
}

fn map_canvas_export_err(vm: &mut Vm, err: CoreEngineError) -> ecmar::EcmaError {
    let msg = err.to_string();
    if matches!(err, CoreEngineError::ActionRejected(_))
        || msg.contains("SecurityError")
        || msg.contains("tainted")
    {
        return throw_dom_exception(vm, "SecurityError", &msg);
    }
    type_error(&msg)
}

fn encode_canvas_bytes(
    vm: &mut Vm,
    handle: &ElementHandle,
    width: u32,
    height: u32,
    mime: &str,
    quality: Option<f64>,
) -> EcmaResult<(Vec<u8>, &'static str)> {
    let key = (handle.doc_id, handle.slot, handle.generation);
    let encoded = with_surface_mut(vm, key, |surface| surface.to_encoded_bytes(mime, quality));
    if let Some(res) = encoded {
        return res.map_err(|e| map_canvas_export_err(vm, e));
    }
    let mut temp = Canvas2D::new(width, height).map_err(|e| range_error(&e.to_string()))?;
    temp.to_encoded_bytes(mime, quality)
        .map_err(|e| map_canvas_export_err(vm, e))
}

fn check_surface_clean(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<()> {
    let key = (handle.doc_id, handle.slot, handle.generation);
    let tainted = with_surface_mut(vm, key, |surface| !surface.is_origin_clean()).unwrap_or(false);
    if tainted {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "canvas is tainted by cross-origin data",
        ));
    }
    Ok(())
}

/// Implementation of `canvas.toDataURL(type?, quality?)` wired on `HTMLCanvasElement.prototype`.
pub(crate) fn element_to_data_url(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some((width, height)) = canvas_dims(vm, &handle)? else {
        return Err(type_error("toDataURL requires an HTMLCanvasElement"));
    };
    check_surface_clean(vm, &handle)?;
    if width == 0 || height == 0 {
        return js_str(vm, "data:,");
    }
    let mime = normalize_export_mime(vm, args, 0);
    let quality = arg_f64(vm, args, 1);
    let (bytes, actual_mime) = encode_canvas_bytes(vm, &handle, width, height, mime, quality)?;
    let b64 = encode_base64(&bytes);
    js_str(vm, &format!("data:{actual_mime};base64,{b64}"))
}

fn to_blob_timer_thunk(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = get_vm_data::<ToBlobQueueRoot>(vm)
        .map(|r| r.0)
        .and_then(|root| vm.host_data_mut::<ToBlobQueue>(root))
        .and_then(|q| q.pending.pop_front());
    if let Some((_, cb, blob)) = next {
        let _ = vm.call_value(cb, js_undef(), &[blob])?;
    }
    Ok(js_undef())
}

/// Implementation of `canvas.toBlob(callback, type?, quality?)` wired on `HTMLCanvasElement.prototype`.
pub(crate) fn element_to_blob(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some((width, height)) = canvas_dims(vm, &handle)? else {
        return Err(type_error("toBlob requires an HTMLCanvasElement"));
    };
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("toBlob requires a callable callback"));
    }
    check_surface_clean(vm, &handle)?;
    let blob_val = if width == 0 || height == 0 {
        js_null()
    } else {
        let mime = normalize_export_mime(vm, args, 1);
        let quality = arg_f64(vm, args, 2);
        let (bytes, actual_mime) = encode_canvas_bytes(vm, &handle, width, height, mime, quality)?;
        let blob_obj = make_blob_object(bytes, actual_mime.to_owned(), vm)?;
        JsValue::from_handle(blob_obj)
    };
    let holder = ensure_to_blob_queue(vm)?;
    if let Some(queue) = vm.host_data_mut::<ToBlobQueue>(holder) {
        queue.pending.push_back((handle.doc_id, cb, blob_val));
    }
    let thunk = vm.alloc_stateless_method(to_blob_timer_thunk)?;
    queue_timer_task(vm, thunk)?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn canvas_to_data_url_jpeg_to_blob_and_taint_errors() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
            <canvas id="cv" width="4" height="4"></canvas>
            <canvas id="tc" width="4" height="4"></canvas>
            <canvas id="zc" width="0" height="4"></canvas>
            <div id="d"></div>
            <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r##"
                var cv = document.getElementById("cv");
                var tc = document.getElementById("tc");
                var zc = document.getElementById("zc");
                var d = document.getElementById("d");
                var ctx = cv.getContext("2d");
                ctx.fillStyle = "#ff0000";
                ctx.fillRect(0, 0, 4, 4);
                var jpeg = cv.toDataURL("image/jpeg", 0.8);
                var badThisUrl = "";
                try { HTMLCanvasElement.prototype.toDataURL.call(d); } catch (e) { badThisUrl = e.name; }
                var badThisBlob = "";
                try { HTMLCanvasElement.prototype.toBlob.call(d, function() {}); } catch (e) { badThisBlob = e.name; }
                var badCb = "";
                try { cv.toBlob(123); } catch (e) { badCb = e.name; }

                var tctx = tc.getContext("2d");
                tctx.drawImage({ src: "https://other.example/img.png" }, 0, 0);
                var taintUrl = "";
                try { tc.toDataURL(); } catch (e) { taintUrl = e.name; }
                var taintBlob = "";
                try { tc.toBlob(function() {}); } catch (e) { taintBlob = e.name; }

                window.__blobRes = "pending";
                cv.toBlob(function(b) {
                    window.__blobRes = (b instanceof Object) + ":" + b.type + ":" + (b.size > 0);
                }, "image/jpeg", 0.5);
                window.__zeroBlob = "pending";
                zc.toBlob(function(b) {
                    window.__zeroBlob = String(b);
                });

                document.getElementById("out").textContent = [
                    jpeg.startsWith("data:image/jpeg;base64,"),
                    jpeg.length > 40,
                    badThisUrl,
                    badThisBlob,
                    badCb,
                    taintUrl,
                    taintBlob,
                    window.__blobRes
                ].join("|");
                "##,
                JsLimits::default(),
                Some("https://app.example/"),
                None,
                &cache,
            )
            .expect("eval canvas export");
        realm
            .eval_script(
                &mut dom,
                r#"document.getElementById("out").textContent += "|" + window.__blobRes + "|" + window.__zeroBlob;"#,
                JsLimits::default(),
                Some("https://app.example/"),
                None,
                &cache,
            )
            .expect("read blob results");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|TypeError|TypeError|TypeError|SecurityError|SecurityError|pending|true:image/jpeg:true|null"
        );
    }
}
