//! Cross-origin `drawImage` helper for `CanvasRenderingContext2D`.

use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{arg, get_prop, js_undef};
use crate::js::element::read_handle_from_value;
use crate::js::iframe::with_doc_dom;

use super::canvas::with_canvas_mut;

pub(super) fn c2d_draw_image(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(src) = extract_image_src(vm, arg(args, 0))?
        && is_cross_origin_src(vm, &src)?
    {
        with_canvas_mut(vm, this, |c| {
            c.mark_tainted();
            Ok(())
        })?;
    }
    Ok(js_undef())
}

fn extract_image_src(vm: &mut Vm, val: JsValue) -> EcmaResult<Option<String>> {
    if let Some(handle) = read_handle_from_value(vm, val) {
        return with_doc_dom(vm, handle.doc_id, |state| {
            let node = state.dom.get_checked(handle.slot, handle.generation)?;
            node.attr("src").map(str::to_owned)
        });
    }
    if let Some(obj) = val.as_handle() {
        let src_val = get_prop(vm, obj, "src")?;
        if !src_val.is_nullish() {
            return Ok(Some(vm.format_value(src_val)));
        }
    }
    Ok(None)
}

fn is_cross_origin_src(vm: &Vm, src: &str) -> EcmaResult<bool> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let base = with_bridge(vm, |state| state.base_url.clone())?;
    let base_parsed = base.as_deref().and_then(|b| Url::parse(b).ok());
    let parsed = match Url::parse(trimmed) {
        Ok(url) => url,
        Err(_) => {
            let Some(resolved) = base_parsed.as_ref().and_then(|b| b.join(trimmed).ok()) else {
                return Ok(false);
            };
            resolved
        }
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Ok(false);
    }
    let Some(base_parsed) = base_parsed else {
        return Ok(true);
    };
    let same = parsed.scheme() == base_parsed.scheme()
        && parsed.host_str() == base_parsed.host_str()
        && parsed.port_or_known_default() == base_parsed.port_or_known_default();
    Ok(!same)
}
