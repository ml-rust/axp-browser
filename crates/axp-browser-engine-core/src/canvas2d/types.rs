//! Shared types, constants, and state structures for [`super::Canvas2D`].

use vello_cpu::kurbo::BezPath;

use crate::error::CoreEngineError;

/// Maximum pixel width or height permitted for a `Canvas2D` backing surface.
pub const MAX_CANVAS_DIM: u32 = 4_096;

/// Maximum byte size permitted for a `Canvas2D` RGBA8 backing surface (`16 MiB`).
pub const MAX_CANVAS_BYTES: usize = 16 * 1024 * 1024;

/// Maximum aggregate RGBA8 byte budget across all active `Canvas2D` surfaces (`64 MiB`).
pub const MAX_TOTAL_CANVAS_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of queued draw operations before an automatic flush occurs.
pub(crate) const MAX_PENDING_OPS: usize = 16_384;

/// Maximum path elements retained in the active path before ignoring additions.
pub(crate) const MAX_PATH_ELEMENTS: usize = 16_384;

/// Maximum `save()` / `restore()` state stack depth.
pub(crate) const MAX_STATE_STACK_DEPTH: usize = 128;

/// Maximum nested `clip()` paths intersected per state.
pub(crate) const MAX_CLIP_PATHS: usize = 16;

/// Maximum color stops permitted on a single gradient object.
pub(crate) const MAX_GRADIENT_STOPS: usize = 64;

/// Maximum dash segments stored by `set_line_dash`.
pub(crate) const MAX_LINE_DASH_LEN: usize = 64;

/// Maximum pixel dimension allowed for a `CanvasPattern` source image.
pub(crate) const MAX_PATTERN_DIM: u32 = 2_048;

/// Maximum blur radius clamped for `shadow_blur`.
pub(crate) const MAX_SHADOW_BLUR: f64 = 64.0;

/// Identity 2D affine transform `[a, b, c, d, e, f]`.
pub const IDENTITY_TRANSFORM: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Unpremultiplied RGBA8 pixel data returned by [`super::Canvas2D::get_image_data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasImageData {
    /// Width of the extracted region in pixels.
    pub width: u32,
    /// Height of the extracted region in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub data: Vec<u8>,
}

/// Porter-Duff and separable blend modes for `globalCompositeOperation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CanvasCompositeOp {
    /// Default source-over compositing (`source-over`).
    #[default]
    SourceOver,
    /// Source drawn only where destination is opaque (`source-in`).
    SourceIn,
    /// Source drawn only where destination is transparent (`source-out`).
    SourceOut,
    /// Source drawn over destination where destination is opaque (`source-atop`).
    SourceAtop,
    /// Destination drawn over source (`destination-over`).
    DestinationOver,
    /// Destination kept only where source is opaque (`destination-in`).
    DestinationIn,
    /// Destination kept only where source is transparent (`destination-out`).
    DestinationOut,
    /// Destination drawn over source where source is opaque (`destination-atop`).
    DestinationAtop,
    /// Additive color blend (`lighter`).
    Lighter,
    /// Replace destination with source (`copy`).
    Copy,
    /// Exclusive-or alpha blend (`xor`).
    Xor,
    /// Channel-wise multiply blend (`multiply`).
    Multiply,
    /// Channel-wise screen blend (`screen`).
    Screen,
}

impl CanvasCompositeOp {
    /// Parse a CSS/Canvas2D `globalCompositeOperation` string name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "source-over" => Some(Self::SourceOver),
            "source-in" => Some(Self::SourceIn),
            "source-out" => Some(Self::SourceOut),
            "source-atop" => Some(Self::SourceAtop),
            "destination-over" => Some(Self::DestinationOver),
            "destination-in" => Some(Self::DestinationIn),
            "destination-out" => Some(Self::DestinationOut),
            "destination-atop" => Some(Self::DestinationAtop),
            "lighter" => Some(Self::Lighter),
            "copy" => Some(Self::Copy),
            "xor" => Some(Self::Xor),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            _ => None,
        }
    }

    /// Return the canonical Canvas2D string name for this composite operation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceOver => "source-over",
            Self::SourceIn => "source-in",
            Self::SourceOut => "source-out",
            Self::SourceAtop => "source-atop",
            Self::DestinationOver => "destination-over",
            Self::DestinationIn => "destination-in",
            Self::DestinationOut => "destination-out",
            Self::DestinationAtop => "destination-atop",
            Self::Lighter => "lighter",
            Self::Copy => "copy",
            Self::Xor => "xor",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
        }
    }
}

/// Repetition mode for [`CanvasPattern`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CanvasPatternRepeat {
    /// Repeat horizontally and vertically (`repeat`).
    #[default]
    Repeat,
    /// Repeat horizontally only (`repeat-x`).
    RepeatX,
    /// Repeat vertically only (`repeat-y`).
    RepeatY,
    /// Draw once without tiling (`no-repeat`).
    NoRepeat,
}

impl CanvasPatternRepeat {
    /// Parse a Canvas2D pattern repetition string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" | "repeat" => Some(Self::Repeat),
            "repeat-x" => Some(Self::RepeatX),
            "repeat-y" => Some(Self::RepeatY),
            "no-repeat" => Some(Self::NoRepeat),
            _ => None,
        }
    }
}

/// Color stop along a linear or radial [`CanvasGradient`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Normalized offset in `0.0..=1.0`.
    pub offset: f32,
    /// Unpremultiplied RGBA8 stop color.
    pub color: [u8; 4],
}

/// Linear or radial gradient definition for Canvas2D fills and strokes.
#[derive(Debug, Clone, PartialEq)]
pub enum CanvasGradient {
    /// Linear gradient between `(x0, y0)` and `(x1, y1)`.
    Linear {
        /// Start X coordinate.
        x0: f64,
        /// Start Y coordinate.
        y0: f64,
        /// End X coordinate.
        x1: f64,
        /// End Y coordinate.
        y1: f64,
        /// Sorted color stops.
        stops: Vec<GradientStop>,
    },
    /// Radial gradient between start circle `(x0, y0, r0)` and end circle `(x1, y1, r1)`.
    Radial {
        /// Start circle center X.
        x0: f64,
        /// Start circle center Y.
        y0: f64,
        /// Start circle radius.
        r0: f64,
        /// End circle center X.
        x1: f64,
        /// End circle center Y.
        y1: f64,
        /// End circle radius.
        r1: f64,
        /// Sorted color stops.
        stops: Vec<GradientStop>,
    },
}

impl CanvasGradient {
    /// Create a linear gradient from `(x0, y0)` to `(x1, y1)`.
    #[must_use]
    pub fn linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self::Linear {
            x0,
            y0,
            x1,
            y1,
            stops: Vec::new(),
        }
    }

    /// Create a radial gradient from circle `(x0, y0, r0)` to `(x1, y1, r1)`.
    #[must_use]
    pub fn radial(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Self {
        Self::Radial {
            x0,
            y0,
            r0: r0.max(0.0),
            x1,
            y1,
            r1: r1.max(0.0),
            stops: Vec::new(),
        }
    }

    /// Append a CSS color stop at `offset` (`0.0..=1.0`).
    ///
    /// Returns `false` if `offset` is out of range, `css` is invalid, or the stop cap is reached.
    pub fn add_color_stop(&mut self, offset: f32, css: &str) -> bool {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return false;
        }
        let Some(color) = resolve_css_color(css) else {
            return false;
        };
        let stops = match self {
            Self::Linear { stops, .. } | Self::Radial { stops, .. } => stops,
        };
        if stops.len() >= MAX_GRADIENT_STOPS {
            return false;
        }
        stops.push(GradientStop { offset, color });
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        true
    }

    /// Return the sorted stops slice.
    #[must_use]
    pub fn stops(&self) -> &[GradientStop] {
        match self {
            Self::Linear { stops, .. } | Self::Radial { stops, .. } => stops,
        }
    }

    /// Sample the gradient color at normalized position `t` in `0.0..=1.0`.
    #[must_use]
    pub fn sample_at(&self, t: f32) -> [u8; 4] {
        let stops = self.stops();
        if stops.is_empty() {
            return [0, 0, 0, 0];
        }
        let clamped = t.clamp(0.0, 1.0);
        if clamped <= stops[0].offset {
            return stops[0].color;
        }
        let last = &stops[stops.len() - 1];
        if clamped >= last.offset {
            return last.color;
        }
        for pair in stops.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            if clamped >= a.offset && clamped <= b.offset {
                let span = b.offset - a.offset;
                let frac = if span <= 1e-6 {
                    1.0
                } else {
                    (clamped - a.offset) / span
                };
                return lerp_rgba(a.color, b.color, frac);
            }
        }
        last.color
    }
}

fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let inv = 1.0 - t;
    let lerp_ch = |x: u8, y: u8| -> u8 {
        (f32::from(x) * inv + f32::from(y) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [
        lerp_ch(a[0], b[0]),
        lerp_ch(a[1], b[1]),
        lerp_ch(a[2], b[2]),
        lerp_ch(a[3], b[3]),
    ]
}

/// Repeating RGBA8 image pattern for Canvas2D fills and strokes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasPattern {
    /// Pattern tile width in pixels.
    pub width: u32,
    /// Pattern tile height in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel data (`width * height * 4`).
    pub data: Vec<u8>,
    /// Tiling mode.
    pub repeat: CanvasPatternRepeat,
}

impl CanvasPattern {
    /// Construct a validated [`CanvasPattern`] bounded by `MAX_PATTERN_DIM`.
    pub fn new(
        width: u32,
        height: u32,
        data: Vec<u8>,
        repeat: CanvasPatternRepeat,
    ) -> Result<Self, CoreEngineError> {
        if width == 0 || height == 0 {
            return Err(CoreEngineError::Paint(
                "canvas pattern dimensions must be non-zero".to_owned(),
            ));
        }
        if width > MAX_PATTERN_DIM || height > MAX_PATTERN_DIM {
            return Err(CoreEngineError::Paint(format!(
                "canvas pattern dimensions ({width}x{height}) exceed MAX_PATTERN_DIM ({MAX_PATTERN_DIM})"
            )));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                CoreEngineError::Paint("canvas pattern byte size overflow".to_owned())
            })?;
        if data.len() < expected {
            return Err(CoreEngineError::Paint(format!(
                "canvas pattern buffer length {} smaller than expected {expected}",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            data,
            repeat,
        })
    }

    /// Sample the pattern at integer pixel coordinates `(x, y)`.
    #[must_use]
    pub fn sample_pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let w = self.width as i32;
        let h = self.height as i32;
        if w <= 0 || h <= 0 {
            return [0, 0, 0, 0];
        }
        let sx = match self.repeat {
            CanvasPatternRepeat::Repeat | CanvasPatternRepeat::RepeatX => x.rem_euclid(w),
            CanvasPatternRepeat::RepeatY | CanvasPatternRepeat::NoRepeat => {
                if x < 0 || x >= w {
                    return [0, 0, 0, 0];
                }
                x
            }
        };
        let sy = match self.repeat {
            CanvasPatternRepeat::Repeat | CanvasPatternRepeat::RepeatY => y.rem_euclid(h),
            CanvasPatternRepeat::RepeatX | CanvasPatternRepeat::NoRepeat => {
                if y < 0 || y >= h {
                    return [0, 0, 0, 0];
                }
                y
            }
        };
        let idx = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
        if let Some(px) = self.data.get(idx..idx + 4) {
            [px[0], px[1], px[2], px[3]]
        } else {
            [0, 0, 0, 0]
        }
    }
}

/// Active fill or stroke paint style for [`super::Canvas2D`].
#[derive(Debug, Clone, PartialEq)]
pub enum CanvasPaintStyle {
    /// Solid unpremultiplied RGBA8 color.
    Solid([u8; 4]),
    /// Linear or radial gradient.
    LinearGradient(CanvasGradient),
    /// Radial gradient.
    RadialGradient(CanvasGradient),
    /// Repeating RGBA8 image pattern.
    Pattern(CanvasPattern),
}

impl CanvasPaintStyle {
    /// Return a representative RGBA8 color for string serialization fallbacks.
    #[must_use]
    pub fn representative_color(&self) -> [u8; 4] {
        match self {
            Self::Solid(rgba) => *rgba,
            Self::LinearGradient(g) | Self::RadialGradient(g) => {
                g.stops().last().map_or([0, 0, 0, 255], |s| s.color)
            }
            Self::Pattern(p) => p.sample_pixel(0, 0),
        }
    }
}

/// Text measurement metrics returned by [`super::Canvas2D::measure_text`].
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasTextMetrics {
    /// Total shaped horizontal advance width in CSS pixels.
    pub width: f64,
    /// Actual bounding box ascent above the baseline in CSS pixels.
    pub actual_bounding_box_ascent: f64,
    /// Actual bounding box descent below the baseline in CSS pixels.
    pub actual_bounding_box_descent: f64,
    /// Font bounding box ascent in CSS pixels.
    pub font_bounding_box_ascent: f64,
    /// Font bounding box descent in CSS pixels.
    pub font_bounding_box_descent: f64,
}

/// Axis-aligned clipping rectangle in device pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipRect {
    /// Left bound (inclusive).
    pub x0: f64,
    /// Top bound (inclusive).
    pub y0: f64,
    /// Right bound (exclusive).
    pub x1: f64,
    /// Bottom bound (exclusive).
    pub y1: f64,
}

impl ClipRect {
    /// Intersect this clip rectangle with `other`.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1).max(x0);
        let y1 = self.y1.min(other.y1).max(y0);
        Self { x0, y0, x1, y1 }
    }
}

/// Fast zero-allocation parser for `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, and `rgba()`.
///
/// Falls back to [`super::color::parse_css_color`] for named colors and other forms.
pub(crate) fn resolve_css_color(raw: &str) -> Option<[u8; 4]> {
    parse_css_color_fast(raw).or_else(|| super::color::parse_css_color(raw))
}

fn parse_css_color_fast(raw: &str) -> Option<[u8; 4]> {
    let bytes = raw.as_bytes().trim_ascii();
    if let Some(hex) = bytes.strip_prefix(b"#") {
        return parse_hex_bytes(hex);
    }
    if bytes.len() > 6 && bytes[..5].eq_ignore_ascii_case(b"rgba(") && bytes.ends_with(b")") {
        return parse_rgb_bytes(&bytes[5..bytes.len() - 1]);
    }
    if bytes.len() > 5 && bytes[..4].eq_ignore_ascii_case(b"rgb(") && bytes.ends_with(b")") {
        return parse_rgb_bytes(&bytes[4..bytes.len() - 1]);
    }
    None
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_pair(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

fn parse_hex_bytes(hex: &[u8]) -> Option<[u8; 4]> {
    match hex.len() {
        3 => Some([
            hex_nibble(hex[0])? * 17,
            hex_nibble(hex[1])? * 17,
            hex_nibble(hex[2])? * 17,
            255,
        ]),
        4 => Some([
            hex_nibble(hex[0])? * 17,
            hex_nibble(hex[1])? * 17,
            hex_nibble(hex[2])? * 17,
            hex_nibble(hex[3])? * 17,
        ]),
        6 => Some([
            hex_pair(hex[0], hex[1])?,
            hex_pair(hex[2], hex[3])?,
            hex_pair(hex[4], hex[5])?,
            255,
        ]),
        8 => Some([
            hex_pair(hex[0], hex[1])?,
            hex_pair(hex[2], hex[3])?,
            hex_pair(hex[4], hex[5])?,
            hex_pair(hex[6], hex[7])?,
        ]),
        _ => None,
    }
}

fn next_color_token<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    while let Some((&b, rest)) = bytes.split_first() {
        if matches!(b, b',' | b'/' | b' ' | b'\t') {
            *bytes = rest;
        } else {
            break;
        }
    }
    if bytes.is_empty() {
        return None;
    }
    let end = bytes
        .iter()
        .position(|&b| matches!(b, b',' | b'/' | b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let (tok, rest) = bytes.split_at(end);
    *bytes = rest;
    Some(tok)
}

fn parse_rgb_channel_bytes(tok: &[u8]) -> Option<u8> {
    if !tok.is_empty() && tok.len() <= 3 && tok.iter().all(u8::is_ascii_digit) {
        let mut val: u16 = 0;
        for &b in tok {
            val = val * 10 + u16::from(b - b'0');
        }
        return Some(val.min(255) as u8);
    }
    let v = std::str::from_utf8(tok).ok()?.parse::<f32>().ok()?;
    v.is_finite().then_some(v.round().clamp(0.0, 255.0) as u8)
}

fn parse_alpha_bytes(tok: &[u8]) -> Option<u8> {
    if tok == b"0" {
        return Some(0);
    }
    if tok == b"1" {
        return Some(255);
    }
    let v = std::str::from_utf8(tok).ok()?.parse::<f32>().ok()?;
    v.is_finite()
        .then_some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_rgb_bytes(mut inner: &[u8]) -> Option<[u8; 4]> {
    let r = parse_rgb_channel_bytes(next_color_token(&mut inner)?)?;
    let g = parse_rgb_channel_bytes(next_color_token(&mut inner)?)?;
    let b = parse_rgb_channel_bytes(next_color_token(&mut inner)?)?;
    let a = match next_color_token(&mut inner) {
        Some(tok) => {
            if next_color_token(&mut inner).is_some() {
                return None;
            }
            parse_alpha_bytes(tok)?
        }
        None => 255,
    };
    Some([r, g, b, a])
}

/// Complete saved/restored drawing state for `Canvas2D`.
#[derive(Debug, Clone)]
pub(crate) struct CanvasState {
    pub(crate) transform: [f32; 6],
    pub(crate) clip_rect: ClipRect,
    pub(crate) clip_paths: Vec<BezPath>,
    pub(crate) fill_style_str: String,
    pub(crate) fill_paint: CanvasPaintStyle,
    pub(crate) stroke_style_str: String,
    pub(crate) stroke_paint: CanvasPaintStyle,
    pub(crate) global_alpha: f64,
    pub(crate) composite_op: CanvasCompositeOp,
    pub(crate) font: String,
    pub(crate) line_width: f64,
    pub(crate) line_dash: Vec<f64>,
    pub(crate) line_dash_offset: f64,
    pub(crate) shadow_color_str: String,
    pub(crate) shadow_color: [u8; 4],
    pub(crate) shadow_blur: f64,
    pub(crate) shadow_offset_x: f64,
    pub(crate) shadow_offset_y: f64,
}

impl CanvasState {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            transform: IDENTITY_TRANSFORM,
            clip_rect: ClipRect {
                x0: 0.0,
                y0: 0.0,
                x1: f64::from(width),
                y1: f64::from(height),
            },
            clip_paths: Vec::new(),
            fill_style_str: "#000000".to_owned(),
            fill_paint: CanvasPaintStyle::Solid([0, 0, 0, 255]),
            stroke_style_str: "#000000".to_owned(),
            stroke_paint: CanvasPaintStyle::Solid([0, 0, 0, 255]),
            global_alpha: 1.0,
            composite_op: CanvasCompositeOp::SourceOver,
            font: "10px sans-serif".to_owned(),
            line_width: 1.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            shadow_color_str: "rgba(0, 0, 0, 0.000)".to_owned(),
            shadow_color: [0, 0, 0, 0],
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
        }
    }
}
