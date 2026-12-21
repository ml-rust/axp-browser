//! Pure-Rust SVG 2 DOM-to-display-list builder and bounding box calculation (`getBBox()`).

use std::collections::HashMap;

use axp_browser_proto::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgFillRule, SvgGradientStop, SvgLineCap, SvgLineJoin,
    SvgLinearGradient, SvgPaint, SvgPathSegment, SvgRadialGradient, SvgStyle, SvgTransform,
};

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::layout::Rect;

use super::path_parser::parse_svg_path;
use super::transform_parser::{
    compute_viewbox_transform, parse_number_list, parse_svg_transform, parse_viewbox,
};

const MAX_SVG_DEPTH: usize = 128;
const MAX_SVG_COMMANDS: usize = 65_536;
const MAX_SVG_ROOT_DIM: f32 = 16_384.0;

#[derive(Default)]
struct SvgDefs {
    gradients: HashMap<String, SvgPaint>,
    clips: HashMap<String, SvgClipRect>,
}

/// Build a GPU-free [`SvgDisplayList`] from an `<svg>` element subtree in `dom`.
#[must_use]
pub fn build_svg_display_list(
    dom: &SlabDom,
    svg_slot: u32,
    viewport_w: f32,
    viewport_h: f32,
) -> SvgDisplayList {
    let Some(root) = dom.get(svg_slot) else {
        return SvgDisplayList::default();
    };
    let raw_w = parse_len_opt(root.attr("width"), viewport_w).unwrap_or(viewport_w);
    let width = if raw_w.is_finite() {
        raw_w.clamp(0.0, MAX_SVG_ROOT_DIM)
    } else {
        0.0
    };
    let raw_h = parse_len_opt(root.attr("height"), viewport_h).unwrap_or(viewport_h);
    let height = if raw_h.is_finite() {
        raw_h.clamp(0.0, MAX_SVG_ROOT_DIM)
    } else {
        0.0
    };
    let view_box = root.attr("viewbox").and_then(parse_viewbox);
    let vb_transform =
        compute_viewbox_transform(view_box, width, height, root.attr("preserveaspectratio"));
    let el_transform = root
        .attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    let root_transform = el_transform.multiply(&vb_transform);

    let mut defs = SvgDefs::default();
    collect_defs(dom, root, &mut defs, 0);

    let base_style = resolve_style(root, &SvgStyle::default(), &defs);
    let root_clip = root
        .attr("clip-path")
        .and_then(extract_url_id)
        .and_then(|id| defs.clips.get(id).copied());
    let has_root_group = root_clip.is_some() || (base_style.opacity - 1.0).abs() > 1e-4;
    let mut commands = Vec::new();
    let mut child_base_style = base_style;
    if has_root_group {
        commands.push(SvgDrawCmd::PushGroup {
            opacity: child_base_style.opacity,
            transform: SvgTransform::identity(),
            clip: root_clip,
        });
        child_base_style.opacity = 1.0;
    }
    for &child in &root.children {
        if commands.len() >= MAX_SVG_COMMANDS {
            break;
        }
        walk_svg_node(dom, child, &child_base_style, &defs, &mut commands, 0);
    }
    if has_root_group && commands.len() < MAX_SVG_COMMANDS {
        commands.push(SvgDrawCmd::PopGroup);
    }

    SvgDisplayList {
        width,
        height,
        view_box,
        root_transform,
        commands,
    }
}

fn collect_defs(dom: &SlabDom, node: &NodeSlot, defs: &mut SvgDefs, depth: usize) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    let Some(tag) = node.tag() else {
        return;
    };
    if tag.eq_ignore_ascii_case("lineargradient")
        && let Some(id) = node.attr("id")
    {
        defs.gradients
            .insert(id.to_owned(), parse_linear_gradient(dom, node));
        return;
    }
    if tag.eq_ignore_ascii_case("radialgradient")
        && let Some(id) = node.attr("id")
    {
        defs.gradients
            .insert(id.to_owned(), parse_radial_gradient(dom, node));
        return;
    }
    if tag.eq_ignore_ascii_case("clippath")
        && let Some(id) = node.attr("id")
        && let Some(clip) = parse_clip_path(dom, node)
    {
        defs.clips.insert(id.to_owned(), clip);
        return;
    }
    for &child_idx in &node.children {
        if let Some(child) = dom.get(child_idx) {
            collect_defs(dom, child, defs, depth + 1);
        }
    }
}

fn parse_gradient_stops(dom: &SlabDom, node: &NodeSlot) -> Vec<SvgGradientStop> {
    let mut stops = Vec::new();
    for &child_idx in &node.children {
        let Some(child) = dom.get(child_idx) else {
            continue;
        };
        if !child.tag().is_some_and(|t| t.eq_ignore_ascii_case("stop")) {
            continue;
        }
        let offset = child
            .attr("offset")
            .and_then(parse_offset)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let color_str = attr_or_inline_style(child, "stop-color").unwrap_or("#000");
        let opacity = attr_or_inline_style(child, "stop-opacity")
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let mut color = parse_svg_color(color_str).unwrap_or([0, 0, 0, 255]);
        color[3] = (f32::from(color[3]) * opacity).round().clamp(0.0, 255.0) as u8;
        stops.push(SvgGradientStop { offset, color });
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    stops
}

fn parse_linear_gradient(dom: &SlabDom, node: &NodeSlot) -> SvgPaint {
    let x1 = parse_coord(node.attr("x1"), 0.0);
    let y1 = parse_coord(node.attr("y1"), 0.0);
    let x2 = parse_coord(node.attr("x2"), 1.0);
    let y2 = parse_coord(node.attr("y2"), 0.0);
    let transform = node
        .attr("gradienttransform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    SvgPaint::LinearGradient(SvgLinearGradient {
        x1,
        y1,
        x2,
        y2,
        stops: parse_gradient_stops(dom, node),
        transform,
    })
}

fn parse_radial_gradient(dom: &SlabDom, node: &NodeSlot) -> SvgPaint {
    let cx = parse_coord(node.attr("cx"), 0.5);
    let cy = parse_coord(node.attr("cy"), 0.5);
    let r = parse_coord(node.attr("r"), 0.5).max(0.0);
    let fx = parse_coord(node.attr("fx"), cx);
    let fy = parse_coord(node.attr("fy"), cy);
    let transform = node
        .attr("gradienttransform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    SvgPaint::RadialGradient(SvgRadialGradient {
        cx,
        cy,
        r,
        fx,
        fy,
        stops: parse_gradient_stops(dom, node),
        transform,
    })
}

fn parse_clip_path(dom: &SlabDom, node: &NodeSlot) -> Option<SvgClipRect> {
    for &child_idx in &node.children {
        let child = dom.get(child_idx)?;
        if child.tag().is_some_and(|t| t.eq_ignore_ascii_case("rect")) {
            let x = parse_len(child.attr("x"), 0.0);
            let y = parse_len(child.attr("y"), 0.0);
            let width = parse_len(child.attr("width"), 0.0).max(0.0);
            let height = parse_len(child.attr("height"), 0.0).max(0.0);
            return Some(SvgClipRect {
                x,
                y,
                width,
                height,
            });
        }
    }
    None
}

fn walk_svg_node(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &SvgStyle,
    defs: &SvgDefs,
    out: &mut Vec<SvgDrawCmd>,
    depth: usize,
) {
    if depth > MAX_SVG_DEPTH || out.len() >= MAX_SVG_COMMANDS {
        return;
    }
    let Some(node) = dom.get(slot_idx) else {
        return;
    };
    let Some(tag) = node.tag() else {
        return;
    };
    let lower = tag.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "defs" | "lineargradient" | "radialgradient" | "clippath" | "style" | "title" | "desc"
    ) {
        return;
    }

    let style = resolve_style(node, parent_style, defs);
    let transform = node
        .attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    let clip = node
        .attr("clip-path")
        .and_then(extract_url_id)
        .and_then(|id| defs.clips.get(id).copied());
    let has_group =
        node.attr("transform").is_some() || clip.is_some() || (style.opacity - 1.0).abs() > 1e-4;

    if has_group {
        if out.len() + 2 > MAX_SVG_COMMANDS {
            return;
        }
        out.push(SvgDrawCmd::PushGroup {
            opacity: style.opacity,
            transform,
            clip,
        });
    }

    let mut local_style = style.clone();
    if has_group {
        local_style.opacity = 1.0;
    }

    match lower.as_str() {
        "g" | "svg" => {
            for &child in &node.children {
                walk_svg_node(dom, child, &local_style, defs, out, depth + 1);
            }
        }
        other => emit_svg_primitive(dom, node, other, local_style, out),
    }

    if has_group {
        out.push(SvgDrawCmd::PopGroup);
    }
}

fn emit_svg_primitive(
    dom: &SlabDom,
    node: &NodeSlot,
    tag_lower: &str,
    style: SvgStyle,
    out: &mut Vec<SvgDrawCmd>,
) {
    match tag_lower {
        "path" => {
            if let Some(d) = node.attr("d") {
                out.push(SvgDrawCmd::Path {
                    segments: parse_svg_path(d),
                    style,
                });
            }
        }
        "rect" => {
            let rx = parse_len_opt(node.attr("rx"), 0.0);
            let ry = parse_len_opt(node.attr("ry"), 0.0);
            let (rx, ry) = match (rx, ry) {
                (Some(x), Some(y)) => (x.max(0.0), y.max(0.0)),
                (Some(x), None) => (x.max(0.0), x.max(0.0)),
                (None, Some(y)) => (y.max(0.0), y.max(0.0)),
                (None, None) => (0.0, 0.0),
            };
            out.push(SvgDrawCmd::Rect {
                x: parse_len(node.attr("x"), 0.0),
                y: parse_len(node.attr("y"), 0.0),
                width: parse_len(node.attr("width"), 0.0).max(0.0),
                height: parse_len(node.attr("height"), 0.0).max(0.0),
                rx,
                ry,
                style,
            });
        }
        "circle" => out.push(SvgDrawCmd::Circle {
            cx: parse_len(node.attr("cx"), 0.0),
            cy: parse_len(node.attr("cy"), 0.0),
            r: parse_len(node.attr("r"), 0.0).max(0.0),
            style,
        }),
        "ellipse" => out.push(SvgDrawCmd::Ellipse {
            cx: parse_len(node.attr("cx"), 0.0),
            cy: parse_len(node.attr("cy"), 0.0),
            rx: parse_len(node.attr("rx"), 0.0).max(0.0),
            ry: parse_len(node.attr("ry"), 0.0).max(0.0),
            style,
        }),
        "line" => out.push(SvgDrawCmd::Line {
            x1: parse_len(node.attr("x1"), 0.0),
            y1: parse_len(node.attr("y1"), 0.0),
            x2: parse_len(node.attr("x2"), 0.0),
            y2: parse_len(node.attr("y2"), 0.0),
            style,
        }),
        "polyline" => {
            if let Some(pts) = node.attr("points") {
                out.push(SvgDrawCmd::Polyline {
                    points: parse_points(pts),
                    style,
                });
            }
        }
        "polygon" => {
            if let Some(pts) = node.attr("points") {
                out.push(SvgDrawCmd::Polygon {
                    points: parse_points(pts),
                    style,
                });
            }
        }
        "text" => {
            let text = collect_text_content(dom, node);
            let font_size = attr_or_inline_style(node, "font-size")
                .and_then(|s| parse_len_opt(Some(s), 16.0))
                .unwrap_or(16.0)
                .max(1.0);
            out.push(SvgDrawCmd::Text {
                x: parse_len(node.attr("x"), 0.0),
                y: parse_len(node.attr("y"), 0.0),
                text,
                font_size,
                style,
            });
        }
        _ => {}
    }
}

fn collect_text_content(dom: &SlabDom, node: &NodeSlot) -> String {
    let mut text = String::new();
    for &child_idx in &node.children {
        if let Some(child) = dom.get(child_idx)
            && let NodeKind::Text(ref t) = child.kind
        {
            text.push_str(t);
        }
    }
    text
}

fn resolve_style(node: &NodeSlot, parent: &SvgStyle, defs: &SvgDefs) -> SvgStyle {
    let mut out = parent.clone();
    if let Some(fill) = attr_or_inline_style(node, "fill") {
        out.fill = parse_paint(fill, defs);
    }
    if let Some(stroke) = attr_or_inline_style(node, "stroke") {
        out.stroke = parse_paint(stroke, defs);
    }
    if let Some(sw) = attr_or_inline_style(node, "stroke-width")
        && let Some(v) = parse_len_opt(Some(sw), out.stroke_width)
    {
        out.stroke_width = v.max(0.0);
    }
    if let Some(fr) = attr_or_inline_style(node, "fill-rule") {
        out.fill_rule = if fr.trim().eq_ignore_ascii_case("evenodd") {
            SvgFillRule::EvenOdd
        } else {
            SvgFillRule::NonZero
        };
    }
    if let Some(cap) = attr_or_inline_style(node, "stroke-linecap") {
        out.line_cap = match cap.trim().to_ascii_lowercase().as_str() {
            "round" => SvgLineCap::Round,
            "square" => SvgLineCap::Square,
            _ => SvgLineCap::Butt,
        };
    }
    if let Some(join) = attr_or_inline_style(node, "stroke-linejoin") {
        out.line_join = match join.trim().to_ascii_lowercase().as_str() {
            "round" => SvgLineJoin::Round,
            "bevel" => SvgLineJoin::Bevel,
            _ => SvgLineJoin::Miter,
        };
    }
    if let Some(op) = attr_or_inline_style(node, "opacity")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
    {
        out.opacity = (out.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    }
    out
}

fn attr_or_inline_style<'a>(node: &'a NodeSlot, prop: &str) -> Option<&'a str> {
    if let Some(style) = node.attr("style") {
        for decl in style.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case(prop)
            {
                return Some(v.trim());
            }
        }
    }
    node.attr(prop)
}

fn parse_paint(raw: &str, defs: &SvgDefs) -> SvgPaint {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("transparent") {
        return SvgPaint::None;
    }
    if let Some(id) = extract_url_id(trimmed) {
        return defs.gradients.get(id).cloned().unwrap_or(SvgPaint::None);
    }
    parse_svg_color(trimmed).map_or(SvgPaint::None, SvgPaint::Solid)
}

fn extract_url_id(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix("url(")?.strip_suffix(')')?.trim();
    let inner = inner.trim_matches('"').trim_matches('\'');
    inner.strip_prefix('#')
}

fn parse_points(raw: &str) -> Vec<[f32; 2]> {
    let nums = parse_number_list(raw);
    nums.as_chunks::<2>().0.to_vec()
}

fn parse_offset(raw: &str) -> Option<f32> {
    let s = raw.trim();
    let val = if let Some(pct) = s.strip_suffix('%') {
        pct.trim().parse::<f32>().ok()? / 100.0
    } else {
        s.parse::<f32>().ok()?
    };
    val.is_finite().then_some(val)
}

fn parse_coord(raw: Option<&str>, default: f32) -> f32 {
    raw.and_then(parse_offset).unwrap_or(default)
}

fn parse_len(raw: Option<&str>, default: f32) -> f32 {
    parse_len_opt(raw, default).unwrap_or(default)
}

fn parse_len_opt(raw: Option<&str>, basis: f32) -> Option<f32> {
    let s = raw?.trim();
    if let Some(pct) = s.strip_suffix('%') {
        let v = pct.trim().parse::<f32>().ok()?;
        return v.is_finite().then_some(basis * v / 100.0);
    }
    let num = s
        .strip_suffix("px")
        .or_else(|| s.strip_suffix("pt"))
        .unwrap_or(s)
        .trim();
    let v = num.parse::<f32>().ok()?;
    v.is_finite().then_some(v)
}

fn parse_svg_color(raw: &str) -> Option<[u8; 4]> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = s.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let n = parse_number_list(inner);
        if n.len() >= 3 {
            return Some([
                n[0].clamp(0.0, 255.0) as u8,
                n[1].clamp(0.0, 255.0) as u8,
                n[2].clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }
    if let Some(inner) = s.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')) {
        let n = parse_number_list(inner);
        if n.len() >= 4 {
            return Some([
                n[0].clamp(0.0, 255.0) as u8,
                n[1].clamp(0.0, 255.0) as u8,
                n[2].clamp(0.0, 255.0) as u8,
                (n[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            ]);
        }
    }
    match s.as_str() {
        "black" => Some([0, 0, 0, 255]),
        "white" => Some([255, 255, 255, 255]),
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 128, 0, 255]),
        "lime" => Some([0, 255, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "cyan" | "aqua" => Some([0, 255, 255, 255]),
        "magenta" | "fuchsia" => Some([255, 0, 255, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "orange" => Some([255, 165, 0, 255]),
        "purple" => Some([128, 0, 128, 255]),
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<[u8; 4]> {
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some([r, g, b, 255])
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some([r, g, b, 255])
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some([r, g, b, a])
        }
        _ => None,
    }
}

struct BboxAccum {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl BboxAccum {
    fn new() -> Self {
        Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        }
    }

    fn include(&mut self, x: f32, y: f32, ctm: &SvgTransform) {
        let (tx, ty) = ctm.apply_point(x, y);
        if tx.is_finite() && ty.is_finite() {
            self.min_x = self.min_x.min(tx);
            self.min_y = self.min_y.min(ty);
            self.max_x = self.max_x.max(tx);
            self.max_y = self.max_y.max(ty);
        }
    }

    fn include_rect_corners(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, ctm: &SvgTransform) {
        self.include(x0, y0, ctm);
        self.include(x1, y0, ctm);
        self.include(x1, y1, ctm);
        self.include(x0, y1, ctm);
    }

    fn finish(self) -> Rect {
        if !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.max_x.is_finite()
            || !self.max_y.is_finite()
            || self.max_x < self.min_x
            || self.max_y < self.min_y
        {
            return Rect::default();
        }
        Rect {
            x: self.min_x,
            y: self.min_y,
            width: self.max_x - self.min_x,
            height: self.max_y - self.min_y,
        }
    }
}

fn include_path_bbox(acc: &mut BboxAccum, segments: &[SvgPathSegment], ctm: &SvgTransform) {
    for seg in segments {
        match *seg {
            SvgPathSegment::MoveTo { x, y } | SvgPathSegment::LineTo { x, y } => {
                acc.include(x, y, ctm);
            }
            SvgPathSegment::QuadTo { x1, y1, x, y } => {
                acc.include(x1, y1, ctm);
                acc.include(x, y, ctm);
            }
            SvgPathSegment::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                acc.include(x1, y1, ctm);
                acc.include(x2, y2, ctm);
                acc.include(x, y, ctm);
            }
            SvgPathSegment::Close => {}
        }
    }
}

fn include_cmd_bbox(acc: &mut BboxAccum, cmd: &SvgDrawCmd, ctm: &SvgTransform) {
    match cmd {
        SvgDrawCmd::Rect {
            x,
            y,
            width,
            height,
            ..
        } => acc.include_rect_corners(*x, *y, *x + *width, *y + *height, ctm),
        SvgDrawCmd::Circle { cx, cy, r, .. } => {
            acc.include_rect_corners(*cx - *r, *cy - *r, *cx + *r, *cy + *r, ctm);
        }
        SvgDrawCmd::Ellipse { cx, cy, rx, ry, .. } => {
            acc.include_rect_corners(*cx - *rx, *cy - *ry, *cx + *rx, *cy + *ry, ctm);
        }
        SvgDrawCmd::Line { x1, y1, x2, y2, .. } => {
            acc.include(*x1, *y1, ctm);
            acc.include(*x2, *y2, ctm);
        }
        SvgDrawCmd::Polyline { points, .. } | SvgDrawCmd::Polygon { points, .. } => {
            for p in points {
                acc.include(p[0], p[1], ctm);
            }
        }
        SvgDrawCmd::Path { segments, .. } => include_path_bbox(acc, segments, ctm),
        SvgDrawCmd::Text {
            x,
            y,
            text,
            font_size,
            ..
        } => {
            let w = (text.chars().count() as f32) * (*font_size) * 0.6;
            acc.include_rect_corners(*x, *y - *font_size, *x + w, *y, ctm);
        }
        SvgDrawCmd::PushGroup { .. } | SvgDrawCmd::PopGroup => {}
    }
}

/// Compute the tight axis-aligned bounding box (`getBBox()`) of an [`SvgDisplayList`].
#[must_use]
pub fn compute_svg_bbox(list: &SvgDisplayList) -> Rect {
    let mut stack = vec![SvgTransform::identity()];
    let mut acc = BboxAccum::new();
    for cmd in &list.commands {
        let ctm = stack.last().copied().unwrap_or_default();
        match cmd {
            SvgDrawCmd::PushGroup { transform, .. } => stack.push(ctm.multiply(transform)),
            SvgDrawCmd::PopGroup => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            other => include_cmd_bbox(&mut acc, other, &ctm),
        }
    }
    acc.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    fn find_svg(dom: &SlabDom) -> u32 {
        (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.tag()) == Some("svg"))
            .expect("svg element")
    }

    #[test]
    fn builds_display_list_with_defs_and_computes_bbox() {
        let html = r##"<!doctype html><html><body>
            <svg width="200" height="100" viewBox="0 0 200 100">
                <defs>
                    <linearGradient id="g1" x1="0" y1="0" x2="1" y2="0">
                        <stop offset="0%" stop-color="#ff0000"/>
                        <stop offset="100%" stop-color="#0000ff"/>
                    </linearGradient>
                </defs>
                <g transform="translate(10, 5)">
                    <rect x="0" y="0" width="50" height="30" fill="url(#g1)"/>
                    <circle cx="80" cy="40" r="10" fill="green"/>
                    <path d="M 0 0 L 20 20 Z" stroke="#000" stroke-width="2"/>
                </g>
            </svg>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let list = build_svg_display_list(&dom, find_svg(&dom), 200.0, 100.0);
        assert_eq!(list.width, 200.0);
        assert_eq!(list.height, 100.0);
        assert!(list.commands.len() >= 4);

        let bbox = compute_svg_bbox(&list);
        assert!((bbox.x - 10.0).abs() < 1e-3);
        assert!((bbox.y - 5.0).abs() < 1e-3);
        assert!((bbox.width - 90.0).abs() < 1e-3);
        assert!((bbox.height - 50.0).abs() < 1e-3);
    }
}
