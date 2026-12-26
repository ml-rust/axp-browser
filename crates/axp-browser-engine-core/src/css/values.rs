//! Modern CSS value parsers: math expressions, border radii, shadows, gradients, transforms.

use super::types::{
    BorderRadii, BoxShadow, Color, GradientStop, Length, LinearGradient, Transform2D,
};

const MAX_MATH_DEPTH: usize = 16;
const MAX_GRADIENT_STOPS: usize = 32;

/// Linear length combination representing `px + pct * basis / 100`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LinearLength {
    px: f32,
    pct: f32,
}

impl LinearLength {
    fn from_px(px: f32) -> Self {
        Self { px, pct: 0.0 }
    }

    fn from_pct(pct: f32) -> Self {
        Self { px: 0.0, pct }
    }

    fn is_finite(self) -> bool {
        self.px.is_finite() && self.pct.is_finite()
    }

    fn into_length(self) -> Option<Length> {
        if !self.is_finite() {
            return None;
        }
        if self.pct.abs() <= f32::EPSILON {
            Some(Length::Px(self.px))
        } else if self.px.abs() <= f32::EPSILON {
            Some(Length::Percent(self.pct))
        } else {
            Some(Length::Calc {
                px: self.px,
                pct: self.pct,
            })
        }
    }

    fn is_unitless_like(self) -> bool {
        self.pct.abs() <= f32::EPSILON
    }
}

/// Parse viewport-relative length units (`vw`, `vh`, `vmin`, `vmax` and `s`/`l`/`d` variants).
pub(super) fn parse_viewport_length(trimmed: &str) -> Option<Length> {
    for (suffix, ctor) in [
        ("dvmin", Length::Vmin as fn(f32) -> Length),
        ("svmin", Length::Vmin),
        ("lvmin", Length::Vmin),
        ("vmin", Length::Vmin),
        ("dvmax", Length::Vmax),
        ("svmax", Length::Vmax),
        ("lvmax", Length::Vmax),
        ("vmax", Length::Vmax),
        ("dvw", Length::Vw),
        ("svw", Length::Vw),
        ("lvw", Length::Vw),
        ("vw", Length::Vw),
        ("dvh", Length::Vh),
        ("svh", Length::Vh),
        ("lvh", Length::Vh),
        ("vh", Length::Vh),
    ] {
        if let Some(num) = trimmed.strip_suffix(suffix)
            && let Ok(n) = num.trim().parse::<f32>()
            && n.is_finite()
        {
            return Some(ctor(n));
        }
    }
    None
}

/// Parse a CSS math length expression (`calc(...)`, `min(...)`, `max(...)`, `clamp(...)`).
pub(super) fn parse_math_length(value: &str) -> Option<Length> {
    let trimmed = value.trim();
    if is_math_call(trimmed) {
        return eval_math_call(trimmed, 0)?.into_length();
    }
    None
}

fn is_math_call(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("calc(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
        || lower.starts_with("clamp("))
        && lower.ends_with(')')
}

fn eval_math_call(raw: &str, depth: usize) -> Option<LinearLength> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let trimmed = raw.trim();
    let open = trimmed.find('(')?;
    let close = trimmed.rfind(')')?;
    if close <= open || close + 1 != trimmed.len() {
        return None;
    }
    let fn_name = trimmed.get(..open)?.trim().to_ascii_lowercase();
    let inner = trimmed.get(open + 1..close)?.trim();
    if inner.is_empty() {
        return None;
    }
    match fn_name.as_str() {
        "calc" => eval_add_sub(inner, depth + 1),
        "min" => eval_variadic_cmp(inner, depth + 1, true),
        "max" => eval_variadic_cmp(inner, depth + 1, false),
        "clamp" => {
            let args = split_top_level_commas(inner);
            if args.len() != 3 {
                return None;
            }
            let min_v = eval_add_sub(args[0], depth + 1)?;
            let pref_v = eval_add_sub(args[1], depth + 1)?;
            let max_v = eval_add_sub(args[2], depth + 1)?;
            Some(pick_max(min_v, pick_min(pref_v, max_v)))
        }
        _ => None,
    }
}

fn eval_variadic_cmp(inner: &str, depth: usize, want_min: bool) -> Option<LinearLength> {
    let args = split_top_level_commas(inner);
    let first = args.first()?;
    let mut acc = eval_add_sub(first, depth)?;
    for arg in &args[1..] {
        let next = eval_add_sub(arg, depth)?;
        acc = if want_min {
            pick_min(acc, next)
        } else {
            pick_max(acc, next)
        };
    }
    Some(acc)
}

fn pick_min(a: LinearLength, b: LinearLength) -> LinearLength {
    if a.pct.abs() <= f32::EPSILON && b.pct.abs() <= f32::EPSILON {
        LinearLength::from_px(a.px.min(b.px))
    } else if a.px.abs() <= f32::EPSILON && b.px.abs() <= f32::EPSILON {
        LinearLength::from_pct(a.pct.min(b.pct))
    } else if a.px + a.pct <= b.px + b.pct {
        a
    } else {
        b
    }
}

fn pick_max(a: LinearLength, b: LinearLength) -> LinearLength {
    if a.pct.abs() <= f32::EPSILON && b.pct.abs() <= f32::EPSILON {
        LinearLength::from_px(a.px.max(b.px))
    } else if a.px.abs() <= f32::EPSILON && b.px.abs() <= f32::EPSILON {
        LinearLength::from_pct(a.pct.max(b.pct))
    } else if a.px + a.pct >= b.px + b.pct {
        a
    } else {
        b
    }
}

fn eval_add_sub(expr: &str, depth: usize) -> Option<LinearLength> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let parts = split_top_level_ops(expr, &['+', '-']);
    let mut acc = eval_mul_div(parts.first()?.1, depth)?;
    for &(op, term) in &parts[1..] {
        let rhs = eval_mul_div(term, depth)?;
        acc = match op {
            '+' => LinearLength {
                px: acc.px + rhs.px,
                pct: acc.pct + rhs.pct,
            },
            '-' => LinearLength {
                px: acc.px - rhs.px,
                pct: acc.pct - rhs.pct,
            },
            _ => return None,
        };
        if !acc.is_finite() {
            return None;
        }
    }
    Some(acc)
}

fn eval_mul_div(expr: &str, depth: usize) -> Option<LinearLength> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let parts = split_top_level_ops(expr, &['*', '/']);
    let mut acc = eval_atom(parts.first()?.1, depth)?;
    for &(op, term) in &parts[1..] {
        let rhs = eval_atom(term, depth)?;
        acc = match op {
            '*' => {
                if rhs.is_unitless_like() {
                    LinearLength {
                        px: acc.px * rhs.px,
                        pct: acc.pct * rhs.px,
                    }
                } else if acc.is_unitless_like() {
                    LinearLength {
                        px: rhs.px * acc.px,
                        pct: rhs.pct * acc.px,
                    }
                } else {
                    return None;
                }
            }
            '/' => {
                if !rhs.is_unitless_like() || rhs.px.abs() <= f32::EPSILON {
                    return None;
                }
                LinearLength {
                    px: acc.px / rhs.px,
                    pct: acc.pct / rhs.px,
                }
            }
            _ => return None,
        };
        if !acc.is_finite() {
            return None;
        }
    }
    Some(acc)
}

fn eval_atom(raw: &str, depth: usize) -> Option<LinearLength> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('(') && s.ends_with(')') && matching_outer_paren(s) {
        return eval_add_sub(s.get(1..s.len() - 1)?, depth + 1);
    }
    if is_math_call(s) {
        return eval_math_call(s, depth + 1);
    }
    if let Some(pct) = s.strip_suffix('%') {
        let n = pct.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(LinearLength::from_pct(n));
    }
    if let Some(px) = s.strip_suffix("px") {
        let n = px.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(LinearLength::from_px(n));
    }
    if let Some(em) = s.strip_suffix("rem").or_else(|| s.strip_suffix("em")) {
        let n = em.trim().parse::<f32>().ok()?;
        let scaled = n * 16.0;
        return scaled.is_finite().then_some(LinearLength::from_px(scaled));
    }
    let n = s.parse::<f32>().ok()?;
    n.is_finite().then_some(LinearLength::from_px(n))
}

fn matching_outer_paren(s: &str) -> bool {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx + 1 == s.len();
                }
            }
            _ => {}
        }
    }
    false
}

fn split_top_level_ops<'a>(expr: &'a str, ops: &[char]) -> Vec<(char, &'a str)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut current_op = '+';
    let bytes = expr.as_bytes();
    let mut prev_non_ws: Option<char> = None;

    for (idx, ch) in expr.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                prev_non_ws = Some('(');
            }
            ')' => {
                depth = depth.saturating_sub(1);
                prev_non_ws = Some(')');
            }
            c if depth == 0 && ops.contains(&c) => {
                let is_unary = prev_non_ws.is_none()
                    || matches!(prev_non_ws, Some('+' | '-' | '*' | '/' | '(' | ','));
                let add_sub_needs_ws = matches!(c, '+' | '-')
                    && idx > 0
                    && idx + 1 < bytes.len()
                    && !bytes[idx - 1].is_ascii_whitespace()
                    && !bytes[idx + 1].is_ascii_whitespace()
                    && matches!(prev_non_ws, Some('e' | 'E'));
                if is_unary || add_sub_needs_ws {
                    prev_non_ws = Some(c);
                    continue;
                }
                let segment = expr[start..idx].trim();
                if !segment.is_empty() {
                    out.push((current_op, segment));
                }
                current_op = c;
                start = idx + 1;
                prev_non_ws = Some(c);
            }
            c if !c.is_ascii_whitespace() => {
                prev_non_ws = Some(c);
            }
            _ => {}
        }
    }
    let tail = expr[start..].trim();
    if !tail.is_empty() {
        out.push((current_op, tail));
    }
    out
}

pub(super) fn split_top_level_commas(src: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(src[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(src[start..].trim());
    out
}

/// Parse 1–4 corner `border-radius` shorthand values in CSS pixels.
pub(super) fn parse_border_radii(value: &str, parse_px: impl Fn(&str) -> f32) -> BorderRadii {
    let parts: Vec<f32> = value
        .split_ascii_whitespace()
        .take(4)
        .map(|tok| parse_px(tok).max(0.0))
        .collect();
    match parts.as_slice() {
        [a] => BorderRadii::uniform(*a),
        [tl_br, tr_bl] => BorderRadii {
            top_left: *tl_br,
            top_right: *tr_bl,
            bottom_right: *tl_br,
            bottom_left: *tr_bl,
        },
        [tl, tr_bl, br] => BorderRadii {
            top_left: *tl,
            top_right: *tr_bl,
            bottom_right: *br,
            bottom_left: *tr_bl,
        },
        [tl, tr, br, bl, ..] => BorderRadii {
            top_left: *tl,
            top_right: *tr,
            bottom_right: *br,
            bottom_left: *bl,
        },
        [] => BorderRadii::default(),
    }
}

/// Parse a CSS `box-shadow` value (`offset-x offset-y [blur] [spread] color`).
pub(super) fn parse_box_shadow(
    value: &str,
    tokens: &[&str],
    parse_px: impl Fn(&str) -> f32,
    parse_color: impl Fn(&str) -> Option<Color>,
) -> Option<BoxShadow> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    // Use the first shadow when multiple comma-separated shadows are declared.
    let first = split_top_level_commas(trimmed).into_iter().next()?;
    let owned_tokens: Vec<&str>;
    let tok_slice = if first.len() == trimmed.len() {
        tokens
    } else {
        owned_tokens = super::flex_grid::split_top_level_whitespace(first);
        &owned_tokens
    };
    let mut lengths = Vec::with_capacity(4);
    let mut color: Option<Color> = None;
    for &tok in tok_slice {
        if tok.eq_ignore_ascii_case("inset") {
            continue;
        }
        if let Some(c) = parse_color(tok) {
            color = Some(c);
        } else {
            lengths.push(parse_px(tok));
        }
    }
    if lengths.len() < 2 {
        return None;
    }
    Some(BoxShadow {
        offset_x: lengths[0],
        offset_y: lengths[1],
        blur: lengths.get(2).copied().unwrap_or(0.0).max(0.0),
        spread: lengths.get(3).copied().unwrap_or(0.0),
        color: color.unwrap_or(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        }),
    })
}

/// Parse a CSS `linear-gradient(...)` expression.
pub(super) fn parse_linear_gradient(
    value: &str,
    parse_color: impl Fn(&str) -> Option<Color>,
) -> Option<LinearGradient> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("linear-gradient(")
        .and_then(|s| s.strip_suffix(')'))?
        .trim();
    let args = split_top_level_commas(inner);
    if args.len() < 2 {
        return None;
    }
    let (angle_deg, stop_args) = if let Some(angle) = parse_gradient_direction(args[0]) {
        (angle, &args[1..])
    } else {
        (180.0, &args[..])
    };
    if stop_args.len() < 2 {
        return None;
    }
    let mut raw_stops: Vec<(Color, Option<f32>)> = Vec::with_capacity(stop_args.len());
    for stop in stop_args.iter().take(MAX_GRADIENT_STOPS) {
        let parts = super::flex_grid::split_top_level_whitespace(stop);
        let color_tok = parts.first()?;
        let color = parse_color(color_tok)?;
        let pos = parts.get(1).and_then(|p| parse_stop_position(p));
        raw_stops.push((color, pos));
    }
    let last_idx = raw_stops.len().saturating_sub(1);
    let stops = raw_stops
        .into_iter()
        .enumerate()
        .map(|(i, (color, pos))| {
            let default_pos = if last_idx == 0 {
                0.0
            } else {
                i as f32 / last_idx as f32
            };
            GradientStop {
                color,
                position: pos.unwrap_or(default_pos).clamp(0.0, 1.0),
            }
        })
        .collect();
    Some(LinearGradient { angle_deg, stops })
}

fn parse_gradient_direction(dir: &str) -> Option<f32> {
    let d = dir.trim();
    if let Some(deg) = d.strip_suffix("deg") {
        let n = deg.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    match d {
        "to top" => Some(0.0),
        "to top right" | "to right top" => Some(45.0),
        "to right" => Some(90.0),
        "to bottom right" | "to right bottom" => Some(135.0),
        "to bottom" => Some(180.0),
        "to bottom left" | "to left bottom" => Some(225.0),
        "to left" => Some(270.0),
        "to top left" | "to left top" => Some(315.0),
        _ => None,
    }
}

fn parse_stop_position(tok: &str) -> Option<f32> {
    let pct = tok.trim().strip_suffix('%')?;
    let n = pct.trim().parse::<f32>().ok()?;
    n.is_finite().then_some(n / 100.0)
}

/// Parse CSS `transform` functions (`translate`, `translateX`, `translateY`, `scale`, `scaleX`, `scaleY`).
pub(super) fn parse_transform(value: &str, parse_px: impl Fn(&str) -> f32) -> Transform2D {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Transform2D::default();
    }
    let mut tf = Transform2D::default();
    let mut rest = trimmed;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let fn_name = rest[..open].trim().to_ascii_lowercase();
        let inner = rest[open + 1..open + close].trim();
        let args = split_top_level_commas(inner);
        apply_transform_fn(&mut tf, &fn_name, &args, &parse_px);
        rest = &rest[open + close + 1..];
    }
    tf
}

fn apply_transform_fn(
    tf: &mut Transform2D,
    name: &str,
    args: &[&str],
    parse_px: &impl Fn(&str) -> f32,
) {
    match name {
        "translate" => {
            if let Some(x) = args.first() {
                let next = tf.translate_x + parse_px(x);
                if next.is_finite() {
                    tf.translate_x = next;
                }
            }
            if let Some(y) = args.get(1) {
                let next = tf.translate_y + parse_px(y);
                if next.is_finite() {
                    tf.translate_y = next;
                }
            }
        }
        "translatex" => {
            if let Some(x) = args.first() {
                let next = tf.translate_x + parse_px(x);
                if next.is_finite() {
                    tf.translate_x = next;
                }
            }
        }
        "translatey" => {
            if let Some(y) = args.first() {
                let next = tf.translate_y + parse_px(y);
                if next.is_finite() {
                    tf.translate_y = next;
                }
            }
        }
        "scale" => {
            if let Some(sx) = args.first().and_then(|s| s.parse::<f32>().ok())
                && sx.is_finite()
            {
                let sy = args
                    .get(1)
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or(sx);
                let next_x = tf.scale_x * sx;
                let next_y = tf.scale_y * sy;
                if next_x.is_finite() && next_y.is_finite() {
                    tf.scale_x = next_x;
                    tf.scale_y = next_y;
                }
            }
        }
        "scalex" => {
            if let Some(sx) = args.first().and_then(|s| s.parse::<f32>().ok())
                && sx.is_finite()
            {
                let next = tf.scale_x * sx;
                if next.is_finite() {
                    tf.scale_x = next;
                }
            }
        }
        "scaley" => {
            if let Some(sy) = args.first().and_then(|s| s.parse::<f32>().ok())
                && sy.is_finite()
            {
                let next = tf.scale_y * sy;
                if next.is_finite() {
                    tf.scale_y = next;
                }
            }
        }
        _ => {}
    }
}
