//! CSS color parsing/formatting and PNG data-URL encoding for `Canvas2D`.

use image::ImageEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use vello_cpu::color::{AlphaColor, Srgb};

use crate::error::CoreEngineError;

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Convert an unpremultiplied RGBA8 color and `globalAlpha` multiplier to `AlphaColor<Srgb>`.
#[must_use]
pub(crate) fn rgba_to_alpha_color_with_alpha(rgba: [u8; 4], global_alpha: f64) -> AlphaColor<Srgb> {
    let a = (f64::from(rgba[3]) * global_alpha.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8;
    AlphaColor::<Srgb>::from_rgba8(rgba[0], rgba[1], rgba[2], a)
}

/// Format an RGBA8 color as `#rrggbb` or `rgba(r, g, b, a)`.
#[must_use]
pub(crate) fn format_css_color(rgba: [u8; 4]) -> String {
    if rgba[3] == 255 {
        format!("#{:02x}{:02x}{:02x}", rgba[0], rgba[1], rgba[2])
    } else {
        let a = f32::from(rgba[3]) / 255.0;
        format!("rgba({}, {}, {}, {:.3})", rgba[0], rgba[1], rgba[2], a)
    }
}

/// Parse a CSS color string (`#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, or named).
pub(crate) fn parse_css_color(raw: &str) -> Option<[u8; 4]> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_rgb_fn(inner);
    }
    parse_named_color(&trimmed)
}

fn parse_hex_color(hex: &str) -> Option<[u8; 4]> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 | 4 => {
            let r = parse_hex_nibble(bytes[0])? * 17;
            let g = parse_hex_nibble(bytes[1])? * 17;
            let b = parse_hex_nibble(bytes[2])? * 17;
            let a = if bytes.len() == 4 {
                parse_hex_nibble(bytes[3])? * 17
            } else {
                255
            };
            Some([r, g, b, a])
        }
        6 | 8 => {
            let r = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
            let g = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
            let b = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
            let a = if bytes.len() == 8 {
                u8::from_str_radix(hex.get(6..8)?, 16).ok()?
            } else {
                255
            };
            Some([r, g, b, a])
        }
        _ => None,
    }
}

fn parse_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn parse_rgb_fn(inner: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = inner
        .split([',', '/', ' ', '\t'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let parse_chan = |s: &str| -> Option<u8> {
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v.round().clamp(0.0, 255.0) as u8)
    };
    let r = parse_chan(parts[0])?;
    let g = parse_chan(parts[1])?;
    let b = parse_chan(parts[2])?;
    let a = if let Some(raw_a) = parts.get(3) {
        let v = raw_a.parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        255
    };
    Some([r, g, b, a])
}

fn parse_named_color(name: &str) -> Option<[u8; 4]> {
    let rgba = match name {
        "transparent" => [0, 0, 0, 0],
        "black" => [0, 0, 0, 255],
        "white" => [255, 255, 255, 255],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "lime" => [0, 255, 0, 255],
        "blue" => [0, 0, 255, 255],
        "yellow" => [255, 255, 0, 255],
        "cyan" | "aqua" => [0, 255, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255, 255],
        "orange" => [255, 165, 0, 255],
        "purple" => [128, 0, 128, 255],
        "gray" | "grey" => [128, 128, 128, 255],
        "silver" => [192, 192, 192, 255],
        "maroon" => [128, 0, 0, 255],
        "navy" => [0, 0, 128, 255],
        "teal" => [0, 128, 128, 255],
        "olive" => [128, 128, 0, 255],
        _ => return None,
    };
    Some(rgba)
}

fn normalize_jpeg_quality(quality: Option<f64>) -> u8 {
    let q = match quality {
        Some(v) if v.is_finite() && (0.0..=1.0).contains(&v) => v,
        _ => 0.92,
    };
    (q * 100.0).round().clamp(1.0, 100.0) as u8
}

fn rgba_to_rgb_on_black(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.as_chunks::<4>().0 {
        let a = u16::from(px[3]);
        rgb.push(((u16::from(px[0]) * a + 127) / 255) as u8);
        rgb.push(((u16::from(px[1]) * a + 127) / 255) as u8);
        rgb.push(((u16::from(px[2]) * a + 127) / 255) as u8);
    }
    rgb
}

/// Encode RGBA8 pixels into PNG or JPEG bytes.
pub(crate) fn encode_rgba_bytes(
    rgba: &[u8],
    width: u32,
    height: u32,
    mime_type: &str,
    quality: Option<f64>,
) -> Result<(Vec<u8>, &'static str), CoreEngineError> {
    let normalized = mime_type.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    if normalized == "image/jpeg" {
        let rgb = rgba_to_rgb_on_black(rgba);
        let encoder = JpegEncoder::new_with_quality(&mut out, normalize_jpeg_quality(quality));
        encoder
            .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
            .map_err(|err| CoreEngineError::Paint(format!("JPEG encode error: {err}")))?;
        return Ok((out, "image/jpeg"));
    }
    let encoder = PngEncoder::new(&mut out);
    encoder
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|err| CoreEngineError::Paint(format!("PNG encode error: {err}")))?;
    Ok((out, "image/png"))
}

/// Encode RGBA8 pixels into a `data:image/png;base64,...` or `data:image/jpeg;base64,...` data URL.
pub(crate) fn encode_rgba_png_data_url(
    rgba: &[u8],
    width: u32,
    height: u32,
    mime_type: &str,
) -> Result<String, CoreEngineError> {
    let normalized = mime_type.trim().to_ascii_lowercase();
    if !normalized.is_empty() && normalized != "image/png" && normalized != "image/jpeg" {
        return Err(CoreEngineError::Paint(format!(
            "unsupported canvas toDataURL mime type '{mime_type}'"
        )));
    }
    let (bytes, actual_mime) = encode_rgba_bytes(rgba, width, height, &normalized, None)?;
    let b64 = encode_base64(&bytes);
    Ok(format!("data:{actual_mime};base64,{b64}"))
}

/// Encode bytes using standard RFC 4648 base64 alphabet with `=` padding.
#[must_use]
pub(crate) fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = usize::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, usize::from);
        let b2 = chunk.get(2).copied().map_or(0, usize::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[(triple >> 18) & 0x3f] as char);
        out.push(BASE64_TABLE[(triple >> 12) & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[(triple >> 6) & 0x3f] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[triple & 0x3f] as char);
        } else {
            out.push('=');
        }
    }
    out
}
