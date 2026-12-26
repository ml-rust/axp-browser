//! Child `<iframe>` static `srcdoc` parsing, compositing, observation, and search helpers.

use std::collections::HashMap;

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireNodeRef, WireProjectionPatch, WireRect};

use crate::css::{ComputedStyle, StyleMap, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::{
    ChildFrameDoc, collect_script_items, has_body_onload_attr, parse_iframe_sandbox_flags,
};
use crate::layout::{LayoutBox, LayoutTree, Rect, Viewport, compute_layout};
use crate::project::{
    collect_sensitive_wire_rects, find_wire_refs_with_layout,
    project_snapshot_with_layout_and_focus,
};
use crate::raster::{PaintContext, render_rgba_with_text_font_resolver};

use super::frame_state::FrameState;
use super::frame_tree::EngineFrameTree;

const MAX_IFRAME_PAINT_DEPTH: usize = 4;

/// Parse static `<iframe srcdoc="...">` elements into `child_frames` even on pages without scripts.
pub(super) fn populate_static_srcdoc_children(
    dom: &SlabDom,
    base_url: &str,
    child_frames: &mut HashMap<u32, ChildFrameDoc>,
    frame_tree: &mut EngineFrameTree,
) {
    let base_origin = super::frame_state::normalized_origin(base_url);
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        if !dom.is_connected(slot.slot_index) {
            continue;
        }
        if child_frames.contains_key(&slot.slot_index) {
            continue;
        }
        let Some(srcdoc) = slot.attr("srcdoc") else {
            continue;
        };
        let (opaque_origin, allow_scripts) = parse_iframe_sandbox_flags(slot.attr("sandbox"));
        let child_dom = parse_html_chunked(srcdoc);
        let has_scripts = allow_scripts
            && (!collect_script_items(&child_dom).is_empty() || has_body_onload_attr(&child_dom));
        let name = slot.attr("name").unwrap_or("");
        let (child_fid, _doc_id) = frame_tree.resolve_or_attach_child(None, slot.slot_index, name);
        let child_origin = if opaque_origin {
            "null"
        } else {
            base_origin.as_str()
        };
        frame_tree.update_navigation(
            child_fid,
            "about:srcdoc",
            child_origin,
            opaque_origin,
            allow_scripts,
        );
        child_frames.insert(
            slot.slot_index,
            ChildFrameDoc {
                dom: child_dom,
                url: "about:srcdoc".to_owned(),
                generation: slot.generation,
                loaded: !has_scripts,
                write_buf: String::new(),
                opaque_origin,
                allow_scripts,
                inherited_origin_url: Some(base_url.to_owned()),
            },
        );
    }
}

/// Populate `iframe_size` hints from computed layout boxes and styles.
pub(super) fn apply_layout_iframe_sizes(
    all_subresources: &mut [axp_browser_ipc::WireSubresourceHint],
    layout: &LayoutTree,
    styles: &StyleMap,
) {
    for hint in all_subresources {
        if let Some(slot_idx) = hint.iframe_slot
            && let Some(box_) = layout.boxes().iter().find(|b| b.slot_index == slot_idx)
        {
            let content = iframe_content_box(box_, styles.get(&slot_idx));
            if content.width >= 1.0 && content.height >= 1.0 {
                hint.iframe_size =
                    Some((content.width.round() as u32, content.height.round() as u32));
            }
        }
    }
}

/// Compute the inner content rectangle of an `<iframe>` box after subtracting border and padding.
#[must_use]
pub(super) fn iframe_content_box(box_: &LayoutBox, style: Option<&ComputedStyle>) -> Rect {
    let bw = finite_non_neg(box_.border_width);
    let (pl, pr, pt, pb) = style.map_or((0.0, 0.0, 0.0, 0.0), |s| {
        (
            finite_non_neg(s.padding.left),
            finite_non_neg(s.padding.right),
            finite_non_neg(s.padding.top),
            finite_non_neg(s.padding.bottom),
        )
    });
    let x = box_.bounds.x + bw + pl;
    let y = box_.bounds.y + bw + pt;
    let width = (box_.bounds.width - 2.0 * bw - pl - pr).max(0.0);
    let height = (box_.bounds.height - 2.0 * bw - pt - pb).max(0.0);
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Compute the content-box viewport `(width, height)` for an `<iframe>` element in `frame`,
/// falling back to HTML `width`/`height` attributes or `300x150` when not yet laid out.
pub(super) fn compute_iframe_viewport_size(frame: &mut FrameState, iframe_slot: u32) -> (u32, u32) {
    frame.ensure_layout_fresh();
    if let Some(box_) = frame
        .layout
        .boxes()
        .iter()
        .find(|b| b.slot_index == iframe_slot)
    {
        let content = iframe_content_box(box_, frame.styles.get(&iframe_slot));
        if content.width >= 1.0 && content.height >= 1.0 {
            return (content.width.round() as u32, content.height.round() as u32);
        }
    }
    iframe_attr_viewport_size(&frame.dom, iframe_slot)
}

/// Parse HTML `width`/`height` attributes on `iframe_slot`, defaulting to `(300, 150)`.
#[must_use]
pub(super) fn iframe_attr_viewport_size(dom: &SlabDom, iframe_slot: u32) -> (u32, u32) {
    let parse_dim = |name: &str, fallback: u32| -> u32 {
        dom.get(iframe_slot)
            .and_then(|n| n.attr(name))
            .and_then(|raw| raw.trim().trim_end_matches("px").trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map_or(fallback, |v| v.round() as u32)
    };
    (parse_dim("width", 300), parse_dim("height", 150))
}

/// Look up the live DOM for an `<iframe>` slot across same-origin and cross-origin stores.
#[must_use]
pub(super) fn lookup_child_dom(
    frame: &FrameState,
    iframe_slot: u32,
    generation: u32,
) -> Option<&SlabDom> {
    if let Some(child) = frame.child_frames.get(&iframe_slot)
        && child.generation == generation
    {
        return Some(&child.dom);
    }
    if let Some(child_fid) = frame.frame_tree.frame_id_for_parent_slot(None, iframe_slot)
        && let Some(key) = frame.agent_pool.key_for_frame(child_fid)
        && let Some(agent) = frame.agent_pool.get_agent(key)
        && let Some(doc) = agent.docs.get(&child_fid)
    {
        return Some(&doc.dom);
    }
    frame
        .agent_pool
        .doc_for_iframe_slot(iframe_slot, generation)
        .map(|doc| &doc.dom)
}

/// Look up the scroll offset `(scroll_x, scroll_y)` for an `<iframe>` slot backed by an agent.
#[must_use]
pub(super) fn lookup_child_scroll(
    frame: &FrameState,
    iframe_slot: u32,
    generation: u32,
) -> (f32, f32) {
    if let Some(child_fid) = frame.frame_tree.frame_id_for_parent_slot(None, iframe_slot)
        && let Some(key) = frame.agent_pool.key_for_frame(child_fid)
        && let Some(agent) = frame.agent_pool.get_agent(key)
        && let Some(doc) = agent.docs.get(&child_fid)
    {
        return (doc.scroll_x, doc.scroll_y);
    }
    frame
        .agent_pool
        .doc_for_iframe_slot(iframe_slot, generation)
        .map_or((0.0, 0.0), |doc| (doc.scroll_x, doc.scroll_y))
}

/// Render `frame` at `(max_width, max_height)` CSS pixels, composite all visible child iframes,
/// and return [`axp_browser_ipc::RendererToHost::CaptureFrame`].
#[allow(clippy::too_many_arguments)]
pub(super) fn capture_frame_with_iframes<'f, F>(
    frame: &FrameState,
    max_width: u32,
    max_height: u32,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
) -> Result<axp_browser_ipc::RendererToHost, crate::error::CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    let capture_layout = &frame.layout;
    let mut raster = render_rgba_with_text_font_resolver(
        &frame.dom,
        capture_layout,
        &frame.styles,
        paint_ctx,
        &resolve_font,
        max_width,
        max_height,
    )?;
    let (width, height) = (raster.width, raster.height);
    let mut sensitive_rects =
        collect_sensitive_wire_rects(&frame.dom, capture_layout, &frame.styles, width, height);
    composite_child_iframes(
        frame,
        capture_layout,
        &mut raster.rgba,
        width,
        height,
        &mut sensitive_rects,
        paint_ctx,
        &resolve_font,
    );
    let oopif_rects = super::oopif_routing::collect_oopif_rects(frame);
    Ok(axp_browser_ipc::RendererToHost::CaptureFrame {
        width,
        height,
        rgba: raster.rgba,
        sensitive_rects,
        oopif_rects,
    })
}

/// Composite every visible loaded `<iframe>` child surface into the parent capture RGBA buffer,
/// and append translated child redaction rects into `sensitive_rects`.
#[allow(clippy::too_many_arguments)]
pub(super) fn composite_child_iframes<'f, F>(
    frame: &FrameState,
    parent_layout: &LayoutTree,
    parent_rgba: &mut [u8],
    parent_w: u32,
    parent_h: u32,
    sensitive_rects: &mut Vec<WireRect>,
    paint_ctx: &PaintContext<'_>,
    resolve_font: &F,
) where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    composite_child_iframes_inner(
        frame,
        &frame.dom,
        parent_layout,
        &frame.styles,
        parent_rgba,
        parent_w,
        parent_h,
        sensitive_rects,
        paint_ctx,
        resolve_font,
        0,
    );
}

#[allow(clippy::too_many_arguments)]
fn composite_child_iframes_inner<'f, F>(
    frame: &FrameState,
    parent_dom: &SlabDom,
    parent_layout: &LayoutTree,
    parent_styles: &StyleMap,
    parent_rgba: &mut [u8],
    parent_w: u32,
    parent_h: u32,
    sensitive_rects: &mut Vec<WireRect>,
    paint_ctx: &PaintContext<'_>,
    resolve_font: &F,
    depth: usize,
) where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    if depth >= MAX_IFRAME_PAINT_DEPTH || parent_w == 0 || parent_h == 0 {
        return;
    }
    let vp = parent_layout.viewport();
    let sx = parent_w as f32 / vp.width.max(1.0);
    let sy = parent_h as f32 / vp.height.max(1.0);

    for b in parent_layout.boxes() {
        if !b.visible {
            continue;
        }
        let Some(slot) = parent_dom.get(b.slot_index) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        let content = iframe_content_box(b, parent_styles.get(&b.slot_index));
        if content.width < 1.0 || content.height < 1.0 {
            continue;
        }
        let Some(child_dom) = lookup_child_dom(frame, b.slot_index, b.slot_generation) else {
            continue;
        };

        let dst_x0 = ((content.x - vp.scroll_x) * sx).round();
        let dst_y0 = ((content.y - vp.scroll_y) * sy).round();
        let dst_w = (content.width * sx).round().max(1.0) as u32;
        let dst_h = (content.height * sy).round().max(1.0) as u32;
        let Some(clip_rect) = compute_clip_bounds(b, vp, sx, sy, parent_w, parent_h) else {
            continue;
        };

        let (child_scroll_x, child_scroll_y) =
            lookup_child_scroll(frame, b.slot_index, b.slot_generation);
        let child_vp = Viewport {
            width: content.width,
            height: content.height,
            scroll_x: child_scroll_x,
            scroll_y: child_scroll_y,
        };
        let child_styles = compute_styles(child_dom);
        let child_layout = compute_layout(child_dom, &child_styles, child_vp);
        let Ok(mut child_raster) = render_rgba_with_text_font_resolver(
            child_dom,
            &child_layout,
            &child_styles,
            paint_ctx,
            resolve_font,
            dst_w,
            dst_h,
        ) else {
            continue;
        };

        let mut child_sensitive = collect_sensitive_wire_rects(
            child_dom,
            &child_layout,
            &child_styles,
            child_raster.width,
            child_raster.height,
        );
        composite_child_iframes_inner(
            frame,
            child_dom,
            &child_layout,
            &child_styles,
            &mut child_raster.rgba,
            child_raster.width,
            child_raster.height,
            &mut child_sensitive,
            paint_ctx,
            resolve_font,
            depth.saturating_add(1),
        );

        let origin_x = dst_x0 as i32;
        let origin_y = dst_y0 as i32;
        blit_rgba_clipped(
            parent_rgba,
            parent_w,
            parent_h,
            &child_raster.rgba,
            child_raster.width,
            child_raster.height,
            origin_x,
            origin_y,
            clip_rect,
            b.opacity,
        );

        for rect in child_sensitive {
            if let Some(translated) = translate_and_clip_rect(rect, origin_x, origin_y, clip_rect) {
                sensitive_rects.push(translated);
            }
        }
    }
}

/// Append projected nodes from live child `<iframe>` documents into `patch`, offsetting bounds
/// into top-page coordinates.
pub(super) fn append_child_frame_observations(
    frame: &FrameState,
    patch: &mut WireProjectionPatch,
    max_nodes: u32,
) {
    let cap = (max_nodes as usize).clamp(1, MAX_NODES_PER_PATCH);
    for b in frame.layout.boxes() {
        if patch.nodes.len() >= cap {
            break;
        }
        if !b.visible {
            continue;
        }
        let Some(slot) = frame.dom.get(b.slot_index) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        let content = iframe_content_box(b, frame.styles.get(&b.slot_index));
        let Some(child_dom) = lookup_child_dom(frame, b.slot_index, b.slot_generation) else {
            continue;
        };
        let remaining = cap.saturating_sub(patch.nodes.len());
        if remaining == 0 {
            break;
        }
        let (child_scroll_x, child_scroll_y) =
            lookup_child_scroll(frame, b.slot_index, b.slot_generation);
        let child_vp = Viewport {
            width: content.width.max(1.0),
            height: content.height.max(1.0),
            scroll_x: child_scroll_x,
            scroll_y: child_scroll_y,
        };
        let child_styles = compute_styles(child_dom);
        let child_layout = compute_layout(child_dom, &child_styles, child_vp);
        let child_fid = frame
            .frame_tree
            .frame_id_for_parent_slot(None, b.slot_index)
            .or_else(|| {
                frame
                    .agent_pool
                    .frame_id_for_iframe_slot(b.slot_index, b.slot_generation)
            })
            .unwrap_or(frame.frame_id);
        let child_patch = project_snapshot_with_layout_and_focus(
            child_dom,
            &child_layout,
            &child_styles,
            child_fid,
            frame.origin_id,
            frame.document_epoch,
            frame.cursor,
            frame.mutation_seq,
            remaining as u32,
            None,
        );
        for mut node in child_patch.nodes {
            if patch.nodes.len() >= cap {
                break;
            }
            node.bounds[0] += content.x;
            node.bounds[1] += content.y;
            patch.nodes.push(node);
        }
    }
}

/// Append `find` matches from live child `<iframe>` documents into `matches`.
pub(super) fn append_child_frame_find_matches(
    frame: &FrameState,
    query: &str,
    limit: u32,
    matches: &mut Vec<WireNodeRef>,
) {
    let cap = (limit as usize).clamp(1, MAX_NODES_PER_PATCH);
    for b in frame.layout.boxes() {
        if matches.len() >= cap {
            break;
        }
        if !b.visible {
            continue;
        }
        let Some(slot) = frame.dom.get(b.slot_index) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        let Some(child_dom) = lookup_child_dom(frame, b.slot_index, b.slot_generation) else {
            continue;
        };
        let remaining = cap.saturating_sub(matches.len());
        if remaining == 0 {
            break;
        }
        let child_styles = compute_styles(child_dom);
        let child_fid = frame
            .frame_tree
            .frame_id_for_parent_slot(None, b.slot_index)
            .or_else(|| {
                frame
                    .agent_pool
                    .frame_id_for_iframe_slot(b.slot_index, b.slot_generation)
            })
            .unwrap_or(frame.frame_id);
        let found = find_wire_refs_with_layout(
            child_dom,
            &child_styles,
            child_fid,
            frame.origin_id,
            frame.document_epoch,
            query,
            remaining as u32,
        );
        matches.extend(found);
    }
}

fn compute_clip_bounds(
    b: &LayoutBox,
    vp: Viewport,
    sx: f32,
    sy: f32,
    parent_w: u32,
    parent_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let mut doc = b.bounds;
    if let Some(clip) = b.clip_rect {
        doc = doc.intersect(&clip)?;
    }
    let x0 = ((doc.x - vp.scroll_x) * sx)
        .floor()
        .clamp(0.0, parent_w as f32) as u32;
    let y0 = ((doc.y - vp.scroll_y) * sy)
        .floor()
        .clamp(0.0, parent_h as f32) as u32;
    let x1 = ((doc.x + doc.width - vp.scroll_x) * sx)
        .ceil()
        .clamp(0.0, parent_w as f32) as u32;
    let y1 = ((doc.y + doc.height - vp.scroll_y) * sy)
        .ceil()
        .clamp(0.0, parent_h as f32) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

#[allow(clippy::too_many_arguments)]
fn blit_rgba_clipped(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    origin_x: i32,
    origin_y: i32,
    clip: (u32, u32, u32, u32),
    opacity: f32,
) {
    if !opacity.is_finite() || opacity <= 0.001 {
        return;
    }
    let alpha_scale = opacity.clamp(0.0, 1.0);
    let (cx0, cy0, cx1, cy1) = clip;
    let dx_start = origin_x.max(cx0 as i32).max(0) as u32;
    let dy_start = origin_y.max(cy0 as i32).max(0) as u32;
    let dx_end = (origin_x.saturating_add(src_w as i32))
        .min(cx1 as i32)
        .min(dst_w as i32)
        .max(0) as u32;
    let dy_end = (origin_y.saturating_add(src_h as i32))
        .min(cy1 as i32)
        .min(dst_h as i32)
        .max(0) as u32;

    for dy in dy_start..dy_end {
        let sy = (dy as i32 - origin_y) as u32;
        if sy >= src_h {
            continue;
        }
        for dx in dx_start..dx_end {
            let sx = (dx as i32 - origin_x) as u32;
            if sx >= src_w {
                continue;
            }
            let s_idx = ((sy as usize) * (src_w as usize) + (sx as usize)) * 4;
            let d_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            if s_idx + 4 > src.len() || d_idx + 4 > dst.len() {
                continue;
            }
            let sa = (f32::from(src[s_idx + 3]) / 255.0) * alpha_scale;
            if sa >= 0.999 {
                dst[d_idx..d_idx + 4].copy_from_slice(&src[s_idx..s_idx + 4]);
            } else if sa > 0.001 {
                let inv = 1.0 - sa;
                for c in 0..3 {
                    let blended = f32::from(src[s_idx + c]) * sa + f32::from(dst[d_idx + c]) * inv;
                    dst[d_idx + c] = blended.round().clamp(0.0, 255.0) as u8;
                }
                let out_a = sa + (f32::from(dst[d_idx + 3]) / 255.0) * inv;
                dst[d_idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn translate_and_clip_rect(
    rect: WireRect,
    origin_x: i32,
    origin_y: i32,
    clip: (u32, u32, u32, u32),
) -> Option<WireRect> {
    let (cx0, cy0, cx1, cy1) = clip;
    let x0 = (rect.x as i32).saturating_add(origin_x).max(cx0 as i32);
    let y0 = (rect.y as i32).saturating_add(origin_y).max(cy0 as i32);
    let x1 = (rect.x.saturating_add(rect.width) as i32)
        .saturating_add(origin_x)
        .min(cx1 as i32);
    let y1 = (rect.y.saturating_add(rect.height) as i32)
        .saturating_add(origin_y)
        .min(cy1 as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(WireRect {
        x: x0 as u32,
        y: y0 as u32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

fn finite_non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use crate::engine::CoreRenderer;
    use axp_browser_ipc::RendererToHost;

    #[test]
    fn static_srcdoc_iframe_paints_red_box_below_green() {
        let html = r#"<!doctype html><body style="margin:0;background:#fff"><div style="width:100px;height:40px;background:#0a0"></div><iframe style="width:200px;height:120px;border:0;display:block" srcdoc="<body style='margin:0;background:#f00'>RED</body>"></iframe><div id=done>x</div></body>"#;
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/r_top.html",
                Some(html),
                Vec::new(),
            )
            .expect("open url");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected reply: {other:?}"),
        };
        let cap = renderer.capture(frame_id, 1280, 720).expect("capture");
        let (w, rgba) = match cap {
            RendererToHost::CaptureFrame { width, rgba, .. } => (width as usize, rgba),
            other => panic!("unexpected reply: {other:?}"),
        };
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * w + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        let green = px(50, 20);
        assert!(
            green[1] > 120 && green[0] < 40 && green[2] < 40,
            "expected green at (50,20), got {green:?}"
        );
        let red = px(100, 100);
        assert!(
            red[0] > 200 && red[1] < 40 && red[2] < 40,
            "expected red at (100,100), got {red:?}"
        );
    }
}
