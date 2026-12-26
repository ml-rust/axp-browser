//! CSS color value parsing (`#hex`, `rgb`/`rgba`, `hsl`/`hsla`, `color()`, `color-mix()`, and named colors).

use super::types::Color;

const MAX_COLOR_MIX_DEPTH: usize = 8;

/// Parse a CSS color token into an RGBA [`Color`], resolving `currentcolor` (including inside
/// `color-mix()`) against `current` when available.
///
/// Supports 3/4/6/8-digit hex, legacy comma-separated and CSS Color 4 space/slash-separated
/// `rgb()`/`rgba()` and `hsl()`/`hsla()`, `color(srgb|srgb-linear|display-p3 ...)`,
/// `color-mix(in srgb|srgb-linear, ...)`, and standard named colors.
pub(super) fn parse_color_with_current(value: &str, current: Option<Color>) -> Option<Color> {
    parse_color_with_depth(value, current, 0)
}

#[cfg(test)]
fn parse_color(value: &str) -> Option<Color> {
    parse_color_with_current(value, None)
}

fn parse_color_with_depth(value: &str, current: Option<Color>, depth: usize) -> Option<Color> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("currentcolor") {
        return current;
    }
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = strip_color_fn(v, "color-mix(") {
        return parse_color_mix_fn(inner, current, depth);
    }
    if let Some(inner) = strip_color_fn(v, "color(") {
        return parse_color_fn(inner);
    }
    if let Some(inner) = strip_color_fn(v, "rgba(").or_else(|| strip_color_fn(v, "rgb(")) {
        return parse_rgb_color(inner);
    }
    if let Some(inner) = strip_color_fn(v, "hsla(").or_else(|| strip_color_fn(v, "hsl(")) {
        return parse_hsl_color(inner);
    }
    parse_named_color(v)
}

fn strip_color_fn<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = value.get(..prefix.len())?;
    if !rest.eq_ignore_ascii_case(prefix) {
        return None;
    }
    value.get(prefix.len()..)?.strip_suffix(')')
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let bytes = hex.as_bytes();
    let nibble = |b: u8| -> Option<u8> { (b as char).to_digit(16).map(|d| d as u8) };
    let pair = |hi: u8, lo: u8| -> Option<u8> { Some((nibble(hi)? << 4) | nibble(lo)?) };
    match bytes {
        [r, g, b] => Some(Color {
            r: pair(*r, *r)?,
            g: pair(*g, *g)?,
            b: pair(*b, *b)?,
            a: 255,
        }),
        [r, g, b, a] => Some(Color {
            r: pair(*r, *r)?,
            g: pair(*g, *g)?,
            b: pair(*b, *b)?,
            a: pair(*a, *a)?,
        }),
        [r1, r2, g1, g2, b1, b2] => Some(Color {
            r: pair(*r1, *r2)?,
            g: pair(*g1, *g2)?,
            b: pair(*b1, *b2)?,
            a: 255,
        }),
        [r1, r2, g1, g2, b1, b2, a1, a2] => Some(Color {
            r: pair(*r1, *r2)?,
            g: pair(*g1, *g2)?,
            b: pair(*b1, *b2)?,
            a: pair(*a1, *a2)?,
        }),
        _ => None,
    }
}

fn split_color_args(inner: &str) -> Option<([&str; 3], Option<&str>)> {
    let trimmed = inner.trim();
    if trimmed.contains(',') {
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() < 3 || parts.len() > 4 {
            return None;
        }
        return Some(([parts[0], parts[1], parts[2]], parts.get(3).copied()));
    }
    let (channels_part, alpha_part) = match trimmed.split_once('/') {
        Some((lhs, rhs)) => (lhs.trim(), Some(rhs.trim())),
        None => (trimmed, None),
    };
    let parts: Vec<&str> = channels_part.split_ascii_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    Some(([parts[0], parts[1], parts[2]], alpha_part))
}

fn parse_rgb_channel(tok: &str) -> Option<u8> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0);
    }
    if let Some(pct) = tok.strip_suffix('%') {
        let n = pct.trim().parse::<f32>().ok()?;
        return n
            .is_finite()
            .then_some((n.clamp(0.0, 100.0) * 2.55).round() as u8);
    }
    let n = tok.parse::<f32>().ok()?;
    n.is_finite().then_some(n.clamp(0.0, 255.0).round() as u8)
}

fn parse_alpha_channel(tok: &str) -> Option<u8> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0);
    }
    if let Some(pct) = tok.strip_suffix('%') {
        let n = pct.trim().parse::<f32>().ok()?;
        return n
            .is_finite()
            .then_some((n.clamp(0.0, 100.0) * 2.55).round() as u8);
    }
    let n = tok.parse::<f32>().ok()?;
    n.is_finite()
        .then_some((n.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_rgb_color(inner: &str) -> Option<Color> {
    let ([r_tok, g_tok, b_tok], a_tok) = split_color_args(inner)?;
    let r = parse_rgb_channel(r_tok)?;
    let g = parse_rgb_channel(g_tok)?;
    let b = parse_rgb_channel(b_tok)?;
    let a = match a_tok {
        Some(tok) => parse_alpha_channel(tok)?,
        None => 255,
    };
    Some(Color { r, g, b, a })
}

fn parse_hue_deg(tok: &str) -> Option<f32> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let lower = tok.trim().to_ascii_lowercase();
    let deg = if let Some(v) = lower.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()?
    } else if let Some(v) = lower.strip_suffix("turn") {
        v.trim().parse::<f32>().ok()? * 360.0
    } else if let Some(v) = lower.strip_suffix("rad") {
        v.trim().parse::<f32>().ok()?.to_degrees()
    } else if let Some(v) = lower.strip_suffix("grad") {
        v.trim().parse::<f32>().ok()? * 0.9
    } else {
        lower.parse::<f32>().ok()?
    };
    deg.is_finite().then_some(deg.rem_euclid(360.0))
}

fn parse_hsl_component(tok: &str) -> Option<f32> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let raw = tok.strip_suffix('%').map_or(tok, str::trim);
    let n = raw.parse::<f32>().ok()?;
    n.is_finite().then_some((n / 100.0).clamp(0.0, 1.0))
}

fn parse_hsl_color(inner: &str) -> Option<Color> {
    let ([h_tok, s_tok, l_tok], a_tok) = split_color_args(inner)?;
    let h = parse_hue_deg(h_tok)?;
    let s = parse_hsl_component(s_tok)?;
    let l = parse_hsl_component(l_tok)?;
    let a = match a_tok {
        Some(tok) => parse_alpha_channel(tok)?,
        None => 255,
    };
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - 0.5 * c;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Some(Color {
        r: ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        g: ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        b: ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        a,
    })
}

fn parse_unit_channel(tok: &str) -> Option<f32> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    if let Some(pct) = tok.strip_suffix('%') {
        let n = pct.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n / 100.0);
    }
    let n = tok.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
}

fn srgb_to_linear(c: f32) -> f32 {
    let sign = c.signum();
    let abs = c.abs();
    if abs <= 0.04045 {
        c / 12.92
    } else {
        sign * ((abs + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let sign = c.signum();
    let abs = c.abs();
    if abs <= 0.003_130_8 {
        12.92 * c
    } else {
        sign * (1.055 * abs.powf(1.0 / 2.4) - 0.055)
    }
}

fn unit_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn parse_color_fn(inner: &str) -> Option<Color> {
    let trimmed = inner.trim();
    let (lhs, a_tok) = match trimmed.split_once('/') {
        Some((l, r)) => (l.trim(), Some(r.trim())),
        None => (trimmed, None),
    };
    let parts: Vec<&str> = lhs.split_ascii_whitespace().collect();
    if parts.len() != 4 {
        return None;
    }
    let space = parts[0];
    let c0 = parse_unit_channel(parts[1])?;
    let c1 = parse_unit_channel(parts[2])?;
    let c2 = parse_unit_channel(parts[3])?;
    let a = match a_tok {
        Some(tok) => parse_alpha_channel(tok)?,
        None => 255,
    };
    let (sr, sg, sb) = if space.eq_ignore_ascii_case("srgb") {
        (c0, c1, c2)
    } else if space.eq_ignore_ascii_case("srgb-linear") {
        (linear_to_srgb(c0), linear_to_srgb(c1), linear_to_srgb(c2))
    } else if space.eq_ignore_ascii_case("display-p3") {
        let (pr, pg, pb) = (srgb_to_linear(c0), srgb_to_linear(c1), srgb_to_linear(c2));
        let lr = 1.224_940_2 * pr - 0.224_940_2 * pg;
        let lg = -0.042_056_955 * pr + 1.042_056_9 * pg;
        let lb = -0.019_637_555 * pr - 0.078_636_05 * pg + 1.098_273_6 * pb;
        (linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb))
    } else {
        return None;
    };
    Some(Color {
        r: unit_to_u8(sr),
        g: unit_to_u8(sg),
        b: unit_to_u8(sb),
        a,
    })
}

fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 && (c == sep || (sep == ' ' && c.is_ascii_whitespace())) => {
                let piece = s[start..idx].trim();
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn parse_mix_percent(tok: &str) -> Option<f32> {
    let pct = tok.strip_suffix('%')?.trim().parse::<f32>().ok()?;
    (pct.is_finite() && (0.0..=100.0).contains(&pct)).then_some(pct)
}

fn parse_mix_item(
    item: &str,
    current: Option<Color>,
    depth: usize,
) -> Option<(Color, Option<f32>)> {
    let tokens = split_top_level(item, ' ');
    match tokens.as_slice() {
        [only] => Some((parse_color_with_depth(only, current, depth)?, None)),
        [a, b] => {
            if let Some(pct) = parse_mix_percent(b) {
                Some((parse_color_with_depth(a, current, depth)?, Some(pct)))
            } else if let Some(pct) = parse_mix_percent(a) {
                Some((parse_color_with_depth(b, current, depth)?, Some(pct)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_color_mix_fn(inner: &str, current: Option<Color>, depth: usize) -> Option<Color> {
    if depth >= MAX_COLOR_MIX_DEPTH {
        return None;
    }
    let parts = split_top_level(inner, ',');
    if parts.len() != 3 {
        return None;
    }
    let mut method_parts = parts[0].split_ascii_whitespace();
    if !method_parts
        .next()
        .is_some_and(|kw| kw.eq_ignore_ascii_case("in"))
    {
        return None;
    }
    let space = method_parts.next()?;
    if method_parts.next().is_some() {
        return None;
    }
    let is_linear = if space.eq_ignore_ascii_case("srgb") {
        false
    } else if space.eq_ignore_ascii_case("srgb-linear") {
        true
    } else {
        return None;
    };

    let (c1, p1_opt) = parse_mix_item(parts[1], current, depth + 1)?;
    let (c2, p2_opt) = parse_mix_item(parts[2], current, depth + 1)?;
    let (p1, p2) = match (p1_opt, p2_opt) {
        (None, None) => (50.0, 50.0),
        (Some(a), None) => (a, 100.0 - a),
        (None, Some(b)) => (100.0 - b, b),
        (Some(a), Some(b)) => (a, b),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    let alpha_mult = if sum < 100.0 { sum / 100.0 } else { 1.0 };
    let w1 = p1 / sum;
    let w2 = p2 / sum;
    let a1 = f32::from(c1.a) / 255.0;
    let a2 = f32::from(c2.a) / 255.0;
    let mixed_a = a1 * w1 + a2 * w2;
    let out_a = mixed_a * alpha_mult;
    if mixed_a <= 0.0 || out_a <= 0.0 {
        return Some(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        });
    }
    let to_space = |ch: u8| {
        let u = f32::from(ch) / 255.0;
        if is_linear { srgb_to_linear(u) } else { u }
    };
    let from_space = |u: f32| {
        let s = if is_linear { linear_to_srgb(u) } else { u };
        unit_to_u8(s)
    };
    let r = (to_space(c1.r) * a1 * w1 + to_space(c2.r) * a2 * w2) / mixed_a;
    let g = (to_space(c1.g) * a1 * w1 + to_space(c2.g) * a2 * w2) / mixed_a;
    let b = (to_space(c1.b) * a1 * w1 + to_space(c2.b) * a2 * w2) / mixed_a;
    Some(Color {
        r: from_space(r),
        g: from_space(g),
        b: from_space(b),
        a: unit_to_u8(out_a),
    })
}

const NAMED_COLORS: &[(&str, [u8; 3])] = &[
    ("aliceblue", [240, 248, 255]),
    ("aqua", [0, 255, 255]),
    ("azure", [240, 255, 255]),
    ("beige", [245, 245, 220]),
    ("black", [0, 0, 0]),
    ("blue", [0, 0, 255]),
    ("blueviolet", [138, 43, 226]),
    ("brown", [165, 42, 42]),
    ("chocolate", [210, 105, 30]),
    ("coral", [255, 127, 80]),
    ("cornflowerblue", [100, 149, 237]),
    ("crimson", [220, 20, 60]),
    ("cyan", [0, 255, 255]),
    ("darkblue", [0, 0, 139]),
    ("darkgray", [169, 169, 169]),
    ("darkgreen", [0, 100, 0]),
    ("darkgrey", [169, 169, 169]),
    ("darkred", [139, 0, 0]),
    ("darkslategray", [47, 79, 79]),
    ("darkslategrey", [47, 79, 79]),
    ("deeppink", [255, 20, 147]),
    ("deepskyblue", [0, 191, 255]),
    ("dimgray", [105, 105, 105]),
    ("dimgrey", [105, 105, 105]),
    ("dodgerblue", [30, 144, 255]),
    ("firebrick", [178, 34, 34]),
    ("forestgreen", [34, 139, 34]),
    ("fuchsia", [255, 0, 255]),
    ("gainsboro", [220, 220, 220]),
    ("ghostwhite", [248, 248, 255]),
    ("gold", [255, 215, 0]),
    ("goldenrod", [218, 165, 32]),
    ("gray", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("grey", [128, 128, 128]),
    ("hotpink", [255, 105, 180]),
    ("indianred", [205, 92, 92]),
    ("indigo", [75, 0, 130]),
    ("ivory", [255, 255, 240]),
    ("khaki", [240, 230, 140]),
    ("lavender", [230, 230, 250]),
    ("lightblue", [173, 216, 230]),
    ("lightgray", [211, 211, 211]),
    ("lightgreen", [144, 238, 144]),
    ("lightgrey", [211, 211, 211]),
    ("lime", [0, 255, 0]),
    ("linen", [250, 240, 230]),
    ("magenta", [255, 0, 255]),
    ("maroon", [128, 0, 0]),
    ("mediumseagreen", [60, 179, 113]),
    ("midnightblue", [25, 25, 112]),
    ("mintcream", [245, 255, 250]),
    ("navy", [0, 0, 128]),
    ("olive", [128, 128, 0]),
    ("orange", [255, 165, 0]),
    ("orangered", [255, 69, 0]),
    ("orchid", [218, 112, 214]),
    ("peru", [205, 133, 63]),
    ("pink", [255, 192, 203]),
    ("plum", [221, 160, 221]),
    ("purple", [128, 0, 128]),
    ("rebeccapurple", [102, 51, 153]),
    ("red", [255, 0, 0]),
    ("royalblue", [65, 105, 225]),
    ("salmon", [250, 128, 114]),
    ("seagreen", [46, 139, 87]),
    ("sienna", [160, 82, 45]),
    ("silver", [192, 192, 192]),
    ("skyblue", [135, 206, 235]),
    ("slateblue", [106, 90, 205]),
    ("slategray", [112, 128, 144]),
    ("slategrey", [112, 128, 144]),
    ("snow", [255, 250, 250]),
    ("steelblue", [70, 130, 180]),
    ("tan", [210, 180, 140]),
    ("teal", [0, 128, 128]),
    ("tomato", [255, 99, 71]),
    ("turquoise", [64, 224, 208]),
    ("violet", [238, 130, 238]),
    ("wheat", [245, 222, 179]),
    ("white", [255, 255, 255]),
    ("whitesmoke", [245, 245, 245]),
    ("yellow", [255, 255, 0]),
    ("yellowgreen", [154, 205, 50]),
];

fn parse_named_color(name: &str) -> Option<Color> {
    if name.eq_ignore_ascii_case("transparent") {
        return Some(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        });
    }
    if name.len() > 24 || !name.is_ascii() {
        return None;
    }
    let mut buf = [0u8; 24];
    for (dst, &src) in buf.iter_mut().zip(name.as_bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    let lower = std::str::from_utf8(&buf[..name.len()]).ok()?;
    let idx = NAMED_COLORS
        .binary_search_by_key(&lower, |&(k, _)| k)
        .ok()?;
    let [r, g, b] = NAMED_COLORS[idx].1;
    Some(Color { r, g, b, a: 255 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_css_color4_rgb_and_hsl_syntaxes() {
        assert_eq!(
            parse_color("rgb(20 21 38)"),
            Some(Color {
                r: 20,
                g: 21,
                b: 38,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("rgb(20 21 38 / 50%)"),
            Some(Color {
                r: 20,
                g: 21,
                b: 38,
                a: 128,
            })
        );
        assert_eq!(
            parse_color("hsl(237 31% 11%)"),
            Some(Color {
                r: 19,
                g: 20,
                b: 37,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("hsla(240, 100%, 50%, 0.5)"),
            Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 128,
            })
        );
    }

    #[test]
    fn parses_unitless_hsl_and_none_channels() {
        assert_eq!(
            parse_color("hsl(240 100 50)"),
            Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("rgb(none 128 255 / none)"),
            Some(Color {
                r: 0,
                g: 128,
                b: 255,
                a: 0,
            })
        );
        assert_eq!(
            parse_color("hsl(none none 50 / 50%)"),
            Some(Color {
                r: 128,
                g: 128,
                b: 128,
                a: 128,
            })
        );
    }

    #[test]
    fn parses_extended_named_colors_and_table_is_sorted() {
        for pair in NAMED_COLORS.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "NAMED_COLORS must be strictly sorted: {} >= {}",
                pair[0].0,
                pair[1].0
            );
        }
        assert_eq!(
            parse_color("RebeccaPurple"),
            Some(Color {
                r: 102,
                g: 51,
                b: 153,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("whitesmoke"),
            Some(Color {
                r: 245,
                g: 245,
                b: 245,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("slategrey"),
            Some(Color {
                r: 112,
                g: 128,
                b: 144,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("red"),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("transparent"),
            Some(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            })
        );
    }

    #[test]
    fn parses_css_color4_srgb_and_display_p3() {
        assert_eq!(
            parse_color("color(srgb 0.5 0.25 1)"),
            Some(Color {
                r: 128,
                g: 64,
                b: 255,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color(srgb none 50% 100% / 50%)"),
            Some(Color {
                r: 0,
                g: 128,
                b: 255,
                a: 128,
            })
        );
        assert_eq!(
            parse_color("color(display-p3 0.000 0.000 0.000)"),
            Some(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color(display-p3 0.949 0.950 0.949)"),
            Some(Color {
                r: 242,
                g: 242,
                b: 242,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color(display-p3 0.197 0.197 0.197 / 0.5)"),
            Some(Color {
                r: 50,
                g: 50,
                b: 50,
                a: 128,
            })
        );
    }

    #[test]
    fn parses_css_color5_color_mix_in_srgb() {
        assert_eq!(
            parse_color("color-mix(in srgb, red 70%, transparent)"),
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 179,
            })
        );
        assert_eq!(
            parse_color("color-mix(in srgb, #000000 50%, #ffffff)"),
            Some(Color {
                r: 128,
                g: 128,
                b: 128,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color-mix(in srgb, color(display-p3 0.000 0.000 0.000) 60%, white)"),
            Some(Color {
                r: 102,
                g: 102,
                b: 102,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color-mix(in srgb, #000000 25%, #ffffff 25%)"),
            Some(Color {
                r: 128,
                g: 128,
                b: 128,
                a: 128,
            })
        );
    }

    #[test]
    fn resolves_var_inside_color_mix_in_cascade() {
        let html = r#"<!doctype html><html><head><style>
            :root { --mui-palette-custom-primary: color(display-p3 0.197 0.197 0.197); }
            #btn {
                color: color-mix(in srgb, var(--mui-palette-custom-primary) 70%, transparent);
                background-color: var(--mui-palette-custom-primary);
            }
        </style></head><body><div id="btn">Sign In</div></body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let btn_slot = (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some("btn"))
            .expect("btn slot");
        let style = styles.get(&btn_slot).expect("btn style");
        assert_eq!(
            style.background,
            Some(Color {
                r: 50,
                g: 50,
                b: 50,
                a: 255,
            })
        );
        assert_eq!(
            style.color,
            Some(Color {
                r: 50,
                g: 50,
                b: 50,
                a: 179,
            })
        );
    }

    #[test]
    fn parses_color_mix_with_ascii_whitespace_after_in() {
        assert_eq!(
            parse_color("color-mix(in\tsrgb, red 50%, blue)"),
            Some(Color {
                r: 128,
                g: 0,
                b: 128,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color-mix(in\n  srgb-linear, #000000 50%, #ffffff)"),
            parse_color("color-mix(in srgb-linear, #000000 50%, #ffffff)")
        );
        assert_eq!(parse_color("color-mix(insrgb, red 50%, blue)"), None);
        assert_eq!(parse_color("color-mix(in srgb extra, red 50%, blue)"), None);
    }

    #[test]
    fn parses_color_mix_with_currentcolor() {
        let cur = Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        };
        assert_eq!(
            parse_color_with_current("color-mix(in\tsrgb, currentColor 50%, red)", Some(cur)),
            Some(Color {
                r: 128,
                g: 0,
                b: 128,
                a: 255,
            })
        );
        assert_eq!(
            parse_color("color-mix(in srgb, currentColor 50%, red)"),
            None
        );

        let html = r#"<!doctype html><html><head><style>
            #chip {
                color: #0000ff;
                background-color: color-mix(in srgb, currentColor 50%, #ff0000);
            }
        </style></head><body><div id="chip">Tag</div></body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let chip_slot = (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some("chip"))
            .expect("chip slot");
        let style = styles.get(&chip_slot).expect("chip style");
        assert_eq!(
            style.background,
            Some(Color {
                r: 128,
                g: 0,
                b: 128,
                a: 255,
            })
        );
    }
}
