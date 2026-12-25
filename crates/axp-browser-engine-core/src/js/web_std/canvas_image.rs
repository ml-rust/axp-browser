//! Image-data, serialization (`toDataURL`/`toBlob`), and `drawImage` helpers for `<canvas>`.

use ecmar::heap::TypedArrayKind;
use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::canvas2d::{Canvas2D, MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::js::blob::make_blob_object;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, arg_str, define_readonly_prop, get_prop, js_null, js_num, js_str,
    js_undef, range_error, throw_dom_exception, type_error,
};
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::fetch_api::decode_data_url;
use crate::js::iframe::with_doc_dom;

use super::canvas::{
    DEFAULT_CANVAS_HEIGHT, DEFAULT_CANVAS_WIDTH, parse_canvas_dim, with_canvas_by_key_mut,
    with_canvas_mut,
};
use super::helpers::{alloc_typed_array, is_callable};

type CanvasKey = (Option<u32>, u32, u32);

fn canvas_element_dims(vm: &Vm, this: JsValue) -> EcmaResult<(CanvasKey, u32, u32)> {
    let handle = require_live_handle(vm, this)?;
    let dims = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("canvas")) {
            return None;
        }
        let width = parse_canvas_dim(node.attr("width"), DEFAULT_CANVAS_WIDTH);
        let height = parse_canvas_dim(node.attr("height"), DEFAULT_CANVAS_HEIGHT);
        Some((width, height))
    })?;
    let Some((width, height)) = dims else {
        return Err(type_error("method is only valid on <canvas> elements"));
    };
    Ok((
        (handle.doc_id, handle.slot, handle.generation),
        width,
        height,
    ))
}

fn encode_canvas_data_url(
    vm: &mut Vm,
    key: (Option<u32>, u32, u32),
    width: u32,
    height: u32,
    mime: &str,
) -> EcmaResult<String> {
    let requested = if mime.trim().is_empty() {
        "image/png"
    } else {
        mime.trim()
    };
    let encoded = with_canvas_by_key_mut(vm, key, |c| Ok(encode_with_png_fallback(c, requested)))?;
    let result = match encoded {
        Some(res) => res,
        None => {
            let mut blank =
                Canvas2D::new(width, height).map_err(|e| range_error(&e.to_string()))?;
            encode_with_png_fallback(&mut blank, requested)
        }
    };
    result.map_err(|msg| {
        if msg.contains("tainted") || msg.contains("SecurityError") {
            throw_dom_exception(vm, "SecurityError", &msg)
        } else {
            type_error(&msg)
        }
    })
}

fn encode_with_png_fallback(canvas: &mut Canvas2D, mime: &str) -> Result<String, String> {
    match canvas.to_data_url(mime) {
        Ok(url) => Ok(url),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("unsupported canvas toDataURL mime type") && mime != "image/png" {
                canvas
                    .to_data_url("image/png")
                    .map_err(|err| err.to_string())
            } else {
                Err(msg)
            }
        }
    }
}

/// Implementation of `HTMLCanvasElement.prototype.toDataURL(type?, quality?)`.
pub(crate) fn element_to_data_url(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (key, width, height) = canvas_element_dims(vm, this)?;
    let mime = if args.is_empty() || arg(args, 0).is_nullish() {
        String::new()
    } else {
        arg_str(vm, args, 0)
    };
    let url = encode_canvas_data_url(vm, key, width, height, &mime)?;
    js_str(vm, &url)
}

/// Implementation of `HTMLCanvasElement.prototype.toBlob(callback, type?, quality?)`.
pub(crate) fn element_to_blob(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (key, width, height) = canvas_element_dims(vm, this)?;
    let callback = arg(args, 0);
    if !is_callable(vm, callback) {
        return Err(type_error("toBlob requires a callback function"));
    }
    let mime = if args.len() < 2 || arg(args, 1).is_nullish() {
        String::new()
    } else {
        arg_str(vm, args, 1)
    };
    let data_url = encode_canvas_data_url(vm, key, width, height, &mime)?;
    let arg_val = match decode_data_url(&data_url, MAX_CANVAS_BYTES) {
        Some(resp) if !resp.body_bytes.is_empty() => {
            let blob =
                make_blob_object(resp.body_bytes.as_ref().clone(), "image/png".to_owned(), vm)?;
            JsValue::from_handle(blob)
        }
        _ => js_null(),
    };
    let _ = vm.call_value(callback, js_undef(), &[arg_val])?;
    Ok(js_undef())
}

fn build_image_data_object(
    vm: &mut Vm,
    width: u32,
    height: u32,
    data: Vec<u8>,
) -> EcmaResult<JsValue> {
    let data_arr = alloc_typed_array(vm, TypedArrayKind::Uint8Clamped, data)?;
    let obj = alloc_object(vm)?;
    define_readonly_prop(vm, obj, "width", js_num(f64::from(width)))?;
    define_readonly_prop(vm, obj, "height", js_num(f64::from(height)))?;
    define_readonly_prop(vm, obj, "data", JsValue::from_handle(data_arr))?;
    Ok(JsValue::from_handle(obj))
}

pub(super) fn c2d_create_image_data(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    with_canvas_mut(vm, this, |_| Ok(()))?;
    let (w, h) = if args.len() == 1 {
        let src = arg(args, 0)
            .as_handle()
            .ok_or_else(|| type_error("createImageData expects ImageData or (sw, sh)"))?;
        let w_val = get_prop(vm, src, "width")?;
        let h_val = get_prop(vm, src, "height")?;
        let w = vm.to_number(w_val);
        let h = vm.to_number(h_val);
        (w.abs() as u32, h.abs() as u32)
    } else {
        let w = arg_f64(vm, args, 0).unwrap_or(0.0);
        let h = arg_f64(vm, args, 1).unwrap_or(0.0);
        (w.abs() as u32, h.abs() as u32)
    };
    if w == 0 || h == 0 {
        return Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            "createImageData width and height must be non-zero",
        ));
    }
    if w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
        return Err(range_error("ImageData dimensions exceed maximum"));
    }
    let bytes = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| range_error("ImageData size overflow"))? as usize;
    if bytes > MAX_CANVAS_BYTES {
        return Err(range_error("ImageData byte size exceeds maximum"));
    }
    build_image_data_object(vm, w, h, vec![0u8; bytes])
}

pub(super) fn c2d_get_image_data(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let sx = arg_f64(vm, args, 0).unwrap_or(0.0) as i32;
    let sy = arg_f64(vm, args, 1).unwrap_or(0.0) as i32;
    let sw = arg_f64(vm, args, 2).unwrap_or(0.0) as i32;
    let sh = arg_f64(vm, args, 3).unwrap_or(0.0) as i32;
    let img_res = with_canvas_mut(vm, this, |c| Ok(c.get_image_data(sx, sy, sw, sh)))?;
    let img = match img_res {
        Ok(img) => img,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("tainted") || msg.contains("SecurityError") {
                return Err(throw_dom_exception(vm, "SecurityError", &msg));
            }
            return Err(type_error(&msg));
        }
    };
    build_image_data_object(vm, img.width, img.height, img.data)
}

pub(super) fn c2d_draw_image(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source_val = arg(args, 0);
    if let Some(handle) = read_handle_from_value(vm, source_val) {
        let src_key = (handle.doc_id, handle.slot, handle.generation);
        let src_snap = with_canvas_by_key_mut(vm, src_key, |src| {
            let clean = src.is_origin_clean();
            let (w, h, px) = src
                .snapshot_rgba()
                .unwrap_or_else(|| (src.width(), src.height(), Vec::new()));
            Ok((clean, w, h, px))
        })?;
        if let Some((src_clean, src_w, src_h, src_px)) = src_snap {
            return blit_canvas_to_canvas(vm, this, args, src_clean, src_w, src_h, &src_px);
        }
    }
    if let Some(src) = extract_image_src(vm, source_val)?
        && is_cross_origin_src(vm, &src)?
    {
        with_canvas_mut(vm, this, |c| {
            c.mark_tainted();
            Ok(())
        })?;
    }
    Ok(js_undef())
}

fn blit_canvas_to_canvas(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    src_clean: bool,
    src_w: u32,
    src_h: u32,
    src_px: &[u8],
) -> EcmaResult<JsValue> {
    if !src_clean {
        with_canvas_mut(vm, this, |c| {
            c.mark_tainted();
            Ok(())
        })?;
    }
    if src_w == 0
        || src_h == 0
        || src_px.len()
            < (src_w as usize)
                .saturating_mul(src_h as usize)
                .saturating_mul(4)
    {
        return Ok(js_undef());
    }
    let (sx, sy, sw, sh, dx, dy, dw, dh) = if args.len() >= 9 {
        (
            arg_f64(vm, args, 1).unwrap_or(0.0),
            arg_f64(vm, args, 2).unwrap_or(0.0),
            arg_f64(vm, args, 3).unwrap_or(0.0),
            arg_f64(vm, args, 4).unwrap_or(0.0),
            arg_f64(vm, args, 5).unwrap_or(0.0),
            arg_f64(vm, args, 6).unwrap_or(0.0),
            arg_f64(vm, args, 7).unwrap_or(0.0),
            arg_f64(vm, args, 8).unwrap_or(0.0),
        )
    } else if args.len() >= 5 {
        (
            0.0,
            0.0,
            f64::from(src_w),
            f64::from(src_h),
            arg_f64(vm, args, 1).unwrap_or(0.0),
            arg_f64(vm, args, 2).unwrap_or(0.0),
            arg_f64(vm, args, 3).unwrap_or(0.0),
            arg_f64(vm, args, 4).unwrap_or(0.0),
        )
    } else {
        (
            0.0,
            0.0,
            f64::from(src_w),
            f64::from(src_h),
            arg_f64(vm, args, 1).unwrap_or(0.0),
            arg_f64(vm, args, 2).unwrap_or(0.0),
            f64::from(src_w),
            f64::from(src_h),
        )
    };
    if sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0 {
        return Ok(js_undef());
    }
    let dw_u = (dw.round() as u32).min(MAX_CANVAS_DIM);
    let dh_u = (dh.round() as u32).min(MAX_CANVAS_DIM);
    if dw_u == 0 || dh_u == 0 {
        return Ok(js_undef());
    }
    let Some(out_bytes) = (dw_u as usize)
        .checked_mul(dh_u as usize)
        .and_then(|px| px.checked_mul(4))
        .filter(|&n| n <= MAX_CANVAS_BYTES)
    else {
        return Ok(js_undef());
    };
    let mut dst_buf = vec![0u8; out_bytes];
    for y in 0..dh_u {
        let src_y_f = sy + (f64::from(y) + 0.5) * sh / f64::from(dh_u);
        if src_y_f < 0.0 || src_y_f >= f64::from(src_h) {
            continue;
        }
        let src_y = src_y_f as usize;
        for x in 0..dw_u {
            let src_x_f = sx + (f64::from(x) + 0.5) * sw / f64::from(dw_u);
            if src_x_f < 0.0 || src_x_f >= f64::from(src_w) {
                continue;
            }
            let src_x = src_x_f as usize;
            let si = (src_y * src_w as usize + src_x) * 4;
            let di = (y as usize * dw_u as usize + x as usize) * 4;
            if let (Some(src_px_sl), Some(dst_px_sl)) =
                (src_px.get(si..si + 4), dst_buf.get_mut(di..di + 4))
            {
                dst_px_sl.copy_from_slice(src_px_sl);
            }
        }
    }
    with_canvas_mut(vm, this, |c| {
        c.put_image_data(dw_u, dh_u, &dst_buf, dx.round() as i32, dy.round() as i32);
        Ok(())
    })?;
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

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::FetchCacheMap;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn run_js(script: &str) -> Vec<String> {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><canvas id="src" width="4" height="4"></canvas><canvas id="dst" width="4" height="4"></canvas></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .unwrap_or_else(|e| panic!("eval failed: {e}"))
            .console_logs
    }

    #[test]
    fn canvas_to_data_url_and_to_blob() {
        let logs = run_js(
            r##"
            var c = document.getElementById("src");
            var ctx = c.getContext("2d");
            ctx.fillStyle = "#ff0000";
            ctx.fillRect(0, 0, 4, 4);
            var url = c.toDataURL("image/png");
            var blobInfo = "";
            c.toBlob(function(b) {
                blobInfo = b ? (b.type + ":" + (b.size > 0)) : "null";
            }, "image/png");
            console.log(url.indexOf("data:image/png;base64,") === 0);
            console.log(blobInfo);
            "##,
        );
        assert_eq!(logs, vec!["true", "image/png:true"]);
    }

    #[test]
    fn canvas_create_image_data_and_draw_image_blit() {
        let logs = run_js(
            r#"
            var src = document.getElementById("src");
            var sctx = src.getContext("2d");
            var img = sctx.createImageData(2, 2);
            var img2 = sctx.createImageData(img);
            img.data[0] = 255; img.data[1] = 0; img.data[2] = 0; img.data[3] = 255;
            sctx.putImageData(img, 0, 0);
            var dst = document.getElementById("dst");
            var dctx = dst.getContext("2d");
            dctx.drawImage(src, 0, 0);
            var px = dctx.getImageData(0, 0, 1, 1).data;
            console.log([img.width, img.height, img.data.length, img2.width, img2.height].join(","));
            console.log([px[0], px[1], px[2], px[3]].join(","));
            "#,
        );
        assert_eq!(logs, vec!["2,2,16,2,2", "255,0,0,255"]);
    }

    #[test]
    fn canvas_taint_propagates_and_blocks_readback() {
        let logs = run_js(
            r#"
            var src = document.getElementById("src");
            var sctx = src.getContext("2d");
            sctx.drawImage({ src: "https://evil.example/a.png" }, 0, 0);
            var urlErr = "";
            try { src.toDataURL(); } catch (e) { urlErr = e.name; }
            var blobErr = "";
            try { src.toBlob(function() {}); } catch (e) { blobErr = e.name; }
            var dst = document.getElementById("dst");
            var dctx = dst.getContext("2d");
            dctx.drawImage(src, 0, 0);
            var dstErr = "";
            try { dst.toDataURL(); } catch (e) { dstErr = e.name; }
            console.log([urlErr, blobErr, dstErr].join(","));
            "#,
        );
        assert_eq!(logs, vec!["SecurityError,SecurityError,SecurityError"]);
    }
}
