//! Box edge, margin, padding, and border shorthand parsing helpers.

use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::parser::parse_length;
use super::types::{BoxEdges, ComputedStyle, Length, MarginAuto};

pub(super) fn clamp_non_negative_edges(edges: BoxEdges) -> BoxEdges {
    BoxEdges {
        top: edges.top.max(0.0),
        right: edges.right.max(0.0),
        bottom: edges.bottom.max(0.0),
        left: edges.left.max(0.0),
    }
}

pub(super) fn parse_px(value: &str) -> f32 {
    match parse_length(value) {
        Length::Px(px) => px,
        _ => 0.0,
    }
}

pub(super) fn parse_margin_side(value: &str) -> (f32, bool) {
    if value.trim() == "auto" {
        (0.0, true)
    } else {
        (parse_px(value), false)
    }
}

pub(super) fn parse_margin_edges(value: &str) -> (BoxEdges, MarginAuto) {
    let parts: Vec<(f32, bool)> = value
        .split_ascii_whitespace()
        .map(parse_margin_side)
        .collect();
    let (t, r, b, l) = match parts.as_slice() {
        [a] => (*a, *a, *a, *a),
        [v, h] => (*v, *h, *v, *h),
        [t, h, b] => (*t, *h, *b, *h),
        [t, r, b, l, ..] => (*t, *r, *b, *l),
        [] => ((0.0, false), (0.0, false), (0.0, false), (0.0, false)),
    };
    (
        BoxEdges {
            top: t.0,
            right: r.0,
            bottom: b.0,
            left: l.0,
        },
        MarginAuto {
            top: t.1,
            right: r.1,
            bottom: b.1,
            left: l.1,
        },
    )
}

pub(super) fn parse_box_edges(value: &str) -> BoxEdges {
    let parts: Vec<f32> = value.split_ascii_whitespace().map(parse_px).collect();
    match parts.as_slice() {
        [a] => BoxEdges {
            top: *a,
            right: *a,
            bottom: *a,
            left: *a,
        },
        [v, h] => BoxEdges {
            top: *v,
            right: *h,
            bottom: *v,
            left: *h,
        },
        [t, h, b] => BoxEdges {
            top: *t,
            right: *h,
            bottom: *b,
            left: *h,
        },
        [t, r, b, l, ..] => BoxEdges {
            top: *t,
            right: *r,
            bottom: *b,
            left: *l,
        },
        [] => BoxEdges::default(),
    }
}

pub(super) fn apply_border_shorthand(style: &mut ComputedStyle, value: &str) {
    if value == "none" {
        style.border_width = 0.0;
        style.border_color = None;
        return;
    }
    for token in split_top_level_whitespace(value) {
        if token == "currentcolor" {
            style.border_color = style.color;
        } else if let Some(color) = parse_color_with_current(token, style.color) {
            style.border_color = Some(color);
        } else if token.ends_with("px") || token.chars().all(|c| c.is_ascii_digit() || c == '.') {
            style.border_width = parse_px(token).max(0.0);
        }
    }
}
