//! SVG `transform`, `viewBox`, and `preserveAspectRatio` parsers.

use axp_browser_proto::{SvgTransform, SvgViewBox};

/// Parse an SVG `transform` attribute into a composed [`SvgTransform`].
///
/// Supports `translate`, `scale`, `rotate(a [cx cy])`, `skewX`, `skewY`, and `matrix`.
#[must_use]
pub fn parse_svg_transform(raw: &str) -> SvgTransform {
    let mut out = SvgTransform::identity();
    let mut rest = raw.trim();
    while let Some(open) = rest.find('(') {
        let Some(close_rel) = rest[open + 1..].find(')') else {
            break;
        };
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let args_str = &rest[open + 1..open + 1 + close_rel];
        let args = parse_number_list(args_str);
        if let Some(t) = eval_transform_fn(name, &args) {
            out = out.multiply(&t);
        }
        rest = &rest[open + 1 + close_rel + 1..];
    }
    out
}

fn eval_transform_fn(name: &str, args: &[f32]) -> Option<SvgTransform> {
    if name.eq_ignore_ascii_case("translate") {
        let tx = *args.first()?;
        let ty = args.get(1).copied().unwrap_or(0.0);
        return Some(SvgTransform::translate(tx, ty));
    }
    if name.eq_ignore_ascii_case("scale") {
        let sx = *args.first()?;
        let sy = args.get(1).copied().unwrap_or(sx);
        return Some(SvgTransform::scale(sx, sy));
    }
    if name.eq_ignore_ascii_case("rotate") {
        let angle = *args.first()?;
        return if let (Some(&cx), Some(&cy)) = (args.get(1), args.get(2)) {
            Some(SvgTransform::rotate_around(angle, cx, cy))
        } else {
            Some(SvgTransform::rotate(angle))
        };
    }
    if name.eq_ignore_ascii_case("skewx") {
        return Some(SvgTransform::skew_x(*args.first()?));
    }
    if name.eq_ignore_ascii_case("skewy") {
        return Some(SvgTransform::skew_y(*args.first()?));
    }
    if name.eq_ignore_ascii_case("matrix") && args.len() >= 6 {
        return Some(SvgTransform::from_matrix(
            args[0], args[1], args[2], args[3], args[4], args[5],
        ));
    }
    None
}

/// Parse an SVG `viewBox` attribute (`minX minY width height`).
#[must_use]
pub fn parse_viewbox(raw: &str) -> Option<SvgViewBox> {
    let nums = parse_number_list(raw);
    if nums.len() < 4 || nums[2] <= 0.0 || nums[3] <= 0.0 {
        return None;
    }
    Some(SvgViewBox {
        min_x: nums[0],
        min_y: nums[1],
        width: nums[2],
        height: nums[3],
    })
}

/// Compute the affine transform mapping `view_box` into `(viewport_w, viewport_h)`.
///
/// Respects SVG `preserveAspectRatio` alignment (`none`, `xMin`/`xMid`/`xMax`, `YMin`/`YMid`/`YMax`)
/// and meet-or-slice mode (`meet`, `slice`).
#[must_use]
pub fn compute_viewbox_transform(
    view_box: Option<SvgViewBox>,
    viewport_w: f32,
    viewport_h: f32,
    preserve_aspect_ratio: Option<&str>,
) -> SvgTransform {
    let Some(vb) = view_box else {
        return SvgTransform::identity();
    };
    if vb.width <= 0.0 || vb.height <= 0.0 || viewport_w <= 0.0 || viewport_h <= 0.0 {
        return SvgTransform::identity();
    }
    let raw = preserve_aspect_ratio.unwrap_or("xMidYMid meet").trim();
    if raw.eq_ignore_ascii_case("none") {
        let sx = viewport_w / vb.width;
        let sy = viewport_h / vb.height;
        return SvgTransform::scale(sx, sy)
            .multiply(&SvgTransform::translate(-vb.min_x, -vb.min_y));
    }

    let mut parts = raw.split_ascii_whitespace();
    let mut align = parts.next().unwrap_or("xMidYMid");
    if align.eq_ignore_ascii_case("defer") {
        align = parts.next().unwrap_or("xMidYMid");
    }
    let slice = parts
        .next()
        .is_some_and(|m| m.eq_ignore_ascii_case("slice"));

    let sx_raw = viewport_w / vb.width;
    let sy_raw = viewport_h / vb.height;
    let scale = if slice {
        sx_raw.max(sy_raw)
    } else {
        sx_raw.min(sy_raw)
    };

    let (ax, ay) = parse_align_factors(align);
    let tx = (viewport_w - vb.width * scale) * ax - vb.min_x * scale;
    let ty = (viewport_h - vb.height * scale) * ay - vb.min_y * scale;
    SvgTransform::from_matrix(scale, 0.0, 0.0, scale, tx, ty)
}

fn parse_align_factors(align: &str) -> (f32, f32) {
    let lower = align.to_ascii_lowercase();
    let ax = if lower.starts_with("xmin") {
        0.0
    } else if lower.starts_with("xmax") {
        1.0
    } else {
        0.5
    };
    let ay = if lower.contains("ymin") {
        0.0
    } else if lower.contains("ymax") {
        1.0
    } else {
        0.5
    };
    (ax, ay)
}

/// Parse a whitespace- or comma-separated list of finite `f32` values.
pub(super) fn parse_number_list(raw: &str) -> Vec<f32> {
    raw.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok().filter(|v| v.is_finite()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compound_transform() {
        let t = parse_svg_transform("translate(10, 20) scale(2) rotate(90)");
        let (x, y) = t.apply_point(1.0, 0.0);
        assert!((x - 10.0).abs() < 1e-3);
        assert!((y - 22.0).abs() < 1e-3);
    }

    #[test]
    fn computes_viewbox_meet_and_none() {
        let vb = parse_viewbox("0 0 100 50");
        let t_meet = compute_viewbox_transform(vb, 200.0, 200.0, Some("xMidYMid meet"));
        let (cx, cy) = t_meet.apply_point(50.0, 25.0);
        assert!((cx - 100.0).abs() < 1e-3);
        assert!((cy - 100.0).abs() < 1e-3);

        let t_none = compute_viewbox_transform(vb, 200.0, 200.0, Some("none"));
        let (nx, ny) = t_none.apply_point(100.0, 50.0);
        assert!((nx - 200.0).abs() < 1e-3);
        assert!((ny - 200.0).abs() < 1e-3);
    }
}
