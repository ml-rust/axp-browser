//! CSS color value parsing (`#hex`, `rgb`/`rgba`, `hsl`/`hsla`, and named colors).

use super::types::Color;

/// Parse a CSS color token into an RGBA [`Color`].
///
/// Supports 3/4/6/8-digit hex, legacy comma-separated and CSS Color 4 space/slash-separated
/// `rgb()`/`rgba()` and `hsl()`/`hsla()`, and standard named colors.
pub(super) fn parse_color(value: &str) -> Option<Color> {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex_color(hex);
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

fn parse_percent_unit(tok: &str) -> Option<f32> {
    let n = tok.strip_suffix('%')?.trim().parse::<f32>().ok()?;
    n.is_finite().then_some((n / 100.0).clamp(0.0, 1.0))
}

fn parse_hsl_color(inner: &str) -> Option<Color> {
    let ([h_tok, s_tok, l_tok], a_tok) = split_color_args(inner)?;
    let h = parse_hue_deg(h_tok)?;
    let s = parse_percent_unit(s_tok)?;
    let l = parse_percent_unit(l_tok)?;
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

fn parse_named_color(name: &str) -> Option<Color> {
    let lower = name.to_ascii_lowercase();
    let (r, g, b, a) = match lower.as_str() {
        "transparent" => (0, 0, 0, 0),
        "black" => (0, 0, 0, 255),
        "white" => (255, 255, 255, 255),
        "red" => (255, 0, 0, 255),
        "green" => (0, 128, 0, 255),
        "blue" => (0, 0, 255, 255),
        "gray" | "grey" => (128, 128, 128, 255),
        "silver" => (192, 192, 192, 255),
        "yellow" => (255, 255, 0, 255),
        "orange" => (255, 165, 0, 255),
        "purple" => (128, 0, 128, 255),
        "cyan" | "aqua" => (0, 255, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255, 255),
        "navy" => (0, 0, 128, 255),
        "teal" => (0, 128, 128, 255),
        "lime" => (0, 255, 0, 255),
        "maroon" => (128, 0, 0, 255),
        "olive" => (128, 128, 0, 255),
        _ => return None,
    };
    Some(Color { r, g, b, a })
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
}
