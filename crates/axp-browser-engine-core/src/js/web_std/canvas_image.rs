//! Canvas-to-canvas blit and cross-origin `drawImage` helper for `CanvasRenderingContext2D`.

use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::canvas2d::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{arg, arg_f64, get_prop, js_undef};
use crate::js::element::read_handle_from_value;
use crate::js::iframe::with_doc_dom;

use super::canvas::{with_canvas_by_key_mut, with_canvas_mut};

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
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><canvas id="src" width="4" height="4"></canvas><canvas id="dst" width="4" height="4"></canvas></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let mut logs = realm
            .eval_script(
                &mut dom,
                r##"
                var c = document.getElementById("src");
                var ctx = c.getContext("2d");
                ctx.fillStyle = "#ff0000";
                ctx.fillRect(0, 0, 4, 4);
                var url = c.toDataURL("image/png");
                window.__blobInfo = "";
                c.toBlob(function(b) {
                    window.__blobInfo = b ? (b.type + ":" + (b.size > 0)) : "null";
                }, "image/png");
                console.log(url.indexOf("data:image/png;base64,") === 0);
                "##,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .unwrap_or_else(|e| panic!("eval failed: {e}"))
            .console_logs;
        logs.extend(
            realm
                .eval_script(
                    &mut dom,
                    r#"console.log(window.__blobInfo);"#,
                    JsLimits::default(),
                    Some("http://127.0.0.1:8080/index.html"),
                    None,
                    &cache,
                )
                .unwrap_or_else(|e| panic!("eval failed: {e}"))
                .console_logs,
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
