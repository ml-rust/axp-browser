//! Asynchronous `load`/`error` dispatch and dimension state for `<img src="data:...">`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::data_url::{MAX_INLINE_DATA_SCRIPT_BYTES, decode_data_url};
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, js_undef, set_vm_data};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::events::dispatch_event_with_options;
use crate::js::web_apis::push_zero_delay_task;

type ElementKey = (Option<u32>, u32, u32);

#[derive(Default)]
struct ImageDataLoadState {
    entries: HashMap<ElementKey, (bool, Option<(u32, u32)>)>,
}

struct ImageLoadTaskData {
    obj: Handle,
    event_name: &'static str,
    dims: Option<(u32, u32)>,
}

impl HostData for ImageLoadTaskData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.obj));
    }
}

fn key_of(handle: &ElementHandle) -> ElementKey {
    (handle.doc_id, handle.slot, handle.generation)
}

/// Evict cached `data:` URL image load entries for child iframe `doc_id`.
pub(crate) fn evict_doc_image_data_state(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
        st.entries.retain(|k, _| k.0 != Some(doc_id));
    }
}

/// Return the tracked `complete` flag for an `<img>` element loaded from a `data:` URL.
#[must_use]
pub(crate) fn read_image_load_complete(vm: &Vm, handle: &ElementHandle) -> Option<bool> {
    get_vm_data::<ImageDataLoadState>(vm)
        .and_then(|st| st.entries.get(&key_of(handle)).map(|e| e.0))
}

/// Return the decoded `(width, height)` for an `<img>` element loaded from a `data:` URL.
#[must_use]
pub(crate) fn read_image_natural_dims(vm: &Vm, handle: &ElementHandle) -> Option<(u32, u32)> {
    get_vm_data::<ImageDataLoadState>(vm)
        .and_then(|st| st.entries.get(&key_of(handle)).and_then(|e| e.1))
}

fn store_image_state(
    vm: &mut Vm,
    handle: &ElementHandle,
    complete: bool,
    dims: Option<(u32, u32)>,
) {
    let key = key_of(handle);
    if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
        st.entries.insert(key, (complete, dims));
    } else {
        let mut st = ImageDataLoadState::default();
        st.entries.insert(key, (complete, dims));
        set_vm_data(vm, st);
    }
}

fn decode_image_data_url(raw_url: &str) -> (&'static str, Option<(u32, u32)>) {
    let Some(resp) = decode_data_url(raw_url.trim(), MAX_INLINE_DATA_SCRIPT_BYTES) else {
        return ("error", None);
    };
    let is_svg = resp.headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("content-type")
            && v.trim()
                .get(..13)
                .is_some_and(|p| p.eq_ignore_ascii_case("image/svg+xml"))
    });
    if is_svg {
        if resp.body_bytes.is_empty() {
            return ("error", None);
        }
        return ("load", None);
    }
    match image::load_from_memory(&resp.body_bytes) {
        Ok(img) => ("load", Some((img.width(), img.height()))),
        Err(_) => ("error", None),
    }
}

fn run_image_data_load(
    vm: &mut Vm,
    callee: Handle,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some((obj, event_name, dims)) = vm
        .host_data::<ImageLoadTaskData>(callee)
        .map(|d| (d.obj, d.event_name, d.dims))
    else {
        return Ok(js_undef());
    };
    let Some(handle) = read_handle_from_value(vm, JsValue::from_handle(obj)) else {
        return Ok(js_undef());
    };
    store_image_state(vm, &handle, true, dims);
    let _ = dispatch_event_with_options(handle, event_name, false, false, vm);
    Ok(js_undef())
}

/// Schedule a zero-delay `load` or `error` event task when `img.src` is set to a `data:` URL.
///
/// The JS `<img>` object handle is rooted inside the task closure data so detached `new Image()`
/// instances stay alive until their event handler fires.
pub(crate) fn schedule_image_data_url_load(
    vm: &mut Vm,
    img_val: JsValue,
    handle: &ElementHandle,
    raw_url: &str,
) -> EcmaResult<()> {
    let trimmed = raw_url.trim();
    if !trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        if let Some(st) = get_vm_data_mut::<ImageDataLoadState>(vm) {
            st.entries.remove(&key_of(handle));
        }
        return Ok(());
    }
    let Some(img_obj) = img_val.as_handle() else {
        return Ok(());
    };
    let (event_name, dims) = decode_image_data_url(trimmed);
    store_image_state(vm, handle, false, None);
    let cb = vm.alloc_host_fn_with_data(
        run_image_data_load,
        Box::new(ImageLoadTaskData {
            obj: img_obj,
            event_name,
            dims,
        }),
        "",
        0,
    )?;
    push_zero_delay_task(vm, cb, handle.doc_id)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn new_image_data_url_fires_load_and_error_with_natural_dims() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var res = {};
                var im = new Image();
                im.mark = "img";
                im.onload = function () {
                    res.ok = [this.mark, this.complete, this.naturalWidth, this.naturalHeight].join(":");
                    update();
                };
                im.onerror = function () {
                    res.ok = "unexpected-error";
                    update();
                };
                im.src = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

                var bad = new Image();
                bad.mark = "bad";
                bad.onload = function () {
                    res.bad = "unexpected-load";
                    update();
                };
                bad.onerror = function () {
                    res.bad = [this.mark, this.complete, this.naturalWidth, this.naturalHeight].join(":");
                    update();
                };
                bad.src = "data:image/png;base64,%%%invalid%%%";

                function update() {
                    document.getElementById("out").textContent = (res.ok || "") + "|" + (res.bad || "");
                }
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval Image data URL");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "img:true:1:1|bad:true:0:0"
        );
    }
}
