//! Shared pure-Rust SVG 2 display list types for DAG-compliant cross-process rendering.
//!
//! `axp-browser-engine-core` emits [`SvgDisplayList`] without GPU dependencies,
//! `axp-browser-present` transports it across presentation frames, and
//! `axp-browser-shell` rasterizes it on hardware `wgpu` pipelines.

use serde::{Deserialize, Serialize};

/// SVG `viewBox` rectangle in user units (`min_x min_y width height`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SvgViewBox {
    /// Minimum X coordinate in user units.
    pub min_x: f32,
    /// Minimum Y coordinate in user units.
    pub min_y: f32,
    /// Width in user units.
    pub width: f32,
    /// Height in user units.
    pub height: f32,
}

/// 2D affine transform stored as `[a, b, c, d, e, f]` per SVG 2 / CSS Transforms.
///
/// Maps `(x, y)` to `(a*x + c*y + e, b*x + d*y + f)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SvgTransform {
    /// Matrix entries `[a, b, c, d, e, f]`.
    pub matrix: [f32; 6],
}

impl Default for SvgTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl SvgTransform {
    /// Return the identity affine transform.
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }

    /// Return a transform with explicit `[a, b, c, d, e, f]` entries.
    #[must_use]
    pub const fn from_matrix(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self {
            matrix: [a, b, c, d, e, f],
        }
    }

    /// Return a translation transform by `(tx, ty)`.
    #[must_use]
    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self {
            matrix: [1.0, 0.0, 0.0, 1.0, tx, ty],
        }
    }

    /// Return a scaling transform by `(sx, sy)`.
    #[must_use]
    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self {
            matrix: [sx, 0.0, 0.0, sy, 0.0, 0.0],
        }
    }

    /// Return a clockwise rotation transform by `angle_deg` degrees around the origin.
    #[must_use]
    pub fn rotate(angle_deg: f32) -> Self {
        let rad = angle_deg.to_radians();
        let (sin, cos) = rad.sin_cos();
        Self {
            matrix: [cos, sin, -sin, cos, 0.0, 0.0],
        }
    }

    /// Return a clockwise rotation transform by `angle_deg` degrees around `(cx, cy)`.
    #[must_use]
    pub fn rotate_around(angle_deg: f32, cx: f32, cy: f32) -> Self {
        Self::translate(cx, cy)
            .multiply(&Self::rotate(angle_deg))
            .multiply(&Self::translate(-cx, -cy))
    }

    /// Return a horizontal skew transform by `angle_deg` degrees.
    #[must_use]
    pub fn skew_x(angle_deg: f32) -> Self {
        Self {
            matrix: [1.0, 0.0, angle_deg.to_radians().tan(), 1.0, 0.0, 0.0],
        }
    }

    /// Return a vertical skew transform by `angle_deg` degrees.
    #[must_use]
    pub fn skew_y(angle_deg: f32) -> Self {
        Self {
            matrix: [1.0, angle_deg.to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
        }
    }

    /// Multiply `self * other` (applies `other` first, then `self`).
    #[must_use]
    pub fn multiply(&self, other: &Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.matrix;
        let [a2, b2, c2, d2, e2, f2] = other.matrix;
        Self {
            matrix: [
                a1 * a2 + c1 * b2,
                b1 * a2 + d1 * b2,
                a1 * c2 + c1 * d2,
                b1 * c2 + d1 * d2,
                a1 * e2 + c1 * f2 + e1,
                b1 * e2 + d1 * f2 + f1,
            ],
        }
    }

    /// Transform a 2D point `(x, y)` by this affine matrix.
    #[must_use]
    pub fn apply_point(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.matrix;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// Return the approximate uniform scale factor (square root of average squared basis length).
    #[must_use]
    pub fn approx_scale(&self) -> f32 {
        let [a, b, c, d, _, _] = self.matrix;
        let sx = (a * a + b * b).sqrt();
        let sy = (c * c + d * d).sqrt();
        ((sx + sy) * 0.5).max(0.0)
    }
}

/// Color stop within a linear or radial SVG gradient.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SvgGradientStop {
    /// Normalized stop position clamped to `0.0..=1.0`.
    pub offset: f32,
    /// Unpremultiplied RGBA8 color.
    pub color: [u8; 4],
}

/// SVG `<linearGradient>` paint definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgLinearGradient {
    /// Start X coordinate.
    pub x1: f32,
    /// Start Y coordinate.
    pub y1: f32,
    /// End X coordinate.
    pub x2: f32,
    /// End Y coordinate.
    pub y2: f32,
    /// Gradient color stops sorted by ascending `offset`.
    pub stops: Vec<SvgGradientStop>,
    /// Optional `gradientTransform`.
    pub transform: SvgTransform,
}

/// SVG `<radialGradient>` paint definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgRadialGradient {
    /// Outer circle center X.
    pub cx: f32,
    /// Outer circle center Y.
    pub cy: f32,
    /// Outer circle radius.
    pub r: f32,
    /// Focal point X.
    pub fx: f32,
    /// Focal point Y.
    pub fy: f32,
    /// Gradient color stops sorted by ascending `offset`.
    pub stops: Vec<SvgGradientStop>,
    /// Optional `gradientTransform`.
    pub transform: SvgTransform,
}

/// SVG fill or stroke paint server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SvgPaint {
    /// No paint (`none`).
    None,
    /// Solid unpremultiplied RGBA8 color.
    Solid([u8; 4]),
    /// Linear gradient paint server.
    LinearGradient(SvgLinearGradient),
    /// Radial gradient paint server.
    RadialGradient(SvgRadialGradient),
}

/// SVG fill rule for path interiors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SvgFillRule {
    /// Non-zero winding rule (`nonzero`).
    #[default]
    NonZero,
    /// Even-odd parity rule (`evenodd`).
    EvenOdd,
}

/// SVG stroke line-cap style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SvgLineCap {
    /// Flat cap ending at the endpoint (`butt`).
    #[default]
    Butt,
    /// Semicircular cap (`round`).
    Round,
    /// Square cap extending by half the stroke width (`square`).
    Square,
}

/// SVG stroke line-join style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SvgLineJoin {
    /// Sharp miter join (`miter`).
    #[default]
    Miter,
    /// Circular join (`round`).
    Round,
    /// Beveled join (`bevel`).
    Bevel,
}

/// Paint and stroke styling attached to an [`SvgDrawCmd`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgStyle {
    /// Fill paint server.
    pub fill: SvgPaint,
    /// Stroke paint server.
    pub stroke: SvgPaint,
    /// Stroke width in user units.
    pub stroke_width: f32,
    /// Interior fill rule.
    pub fill_rule: SvgFillRule,
    /// Stroke end cap style.
    pub line_cap: SvgLineCap,
    /// Stroke corner join style.
    pub line_join: SvgLineJoin,
    /// Element opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            fill: SvgPaint::Solid([0, 0, 0, 255]),
            stroke: SvgPaint::None,
            stroke_width: 1.0,
            fill_rule: SvgFillRule::NonZero,
            line_cap: SvgLineCap::Butt,
            line_join: SvgLineJoin::Miter,
            opacity: 1.0,
        }
    }
}

/// Single absolute path segment emitted by the SVG 2 path `d` parser.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SvgPathSegment {
    /// Move current point (`M`).
    MoveTo {
        /// Target X coordinate.
        x: f32,
        /// Target Y coordinate.
        y: f32,
    },
    /// Straight line to target point (`L`).
    LineTo {
        /// Target X coordinate.
        x: f32,
        /// Target Y coordinate.
        y: f32,
    },
    /// Quadratic Bézier curve (`Q`).
    QuadTo {
        /// Control point X coordinate.
        x1: f32,
        /// Control point Y coordinate.
        y1: f32,
        /// End point X coordinate.
        x: f32,
        /// End point Y coordinate.
        y: f32,
    },
    /// Cubic Bézier curve (`C`).
    CubicTo {
        /// First control point X coordinate.
        x1: f32,
        /// First control point Y coordinate.
        y1: f32,
        /// Second control point X coordinate.
        x2: f32,
        /// Second control point Y coordinate.
        y2: f32,
        /// End point X coordinate.
        x: f32,
        /// End point Y coordinate.
        y: f32,
    },
    /// Close current subpath (`Z`).
    Close,
}

/// Axis-aligned clipping rectangle in user coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SvgClipRect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

/// Single vector draw or state-stack command inside an [`SvgDisplayList`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SvgDrawCmd {
    /// Arbitrary `<path>` composed of absolute segments.
    Path {
        /// Flattened-command path segments (arcs converted to cubics).
        segments: Vec<SvgPathSegment>,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// `<rect>` primitive with optional rounded corners.
    Rect {
        /// Left coordinate.
        x: f32,
        /// Top coordinate.
        y: f32,
        /// Width.
        width: f32,
        /// Height.
        height: f32,
        /// Horizontal corner radius.
        rx: f32,
        /// Vertical corner radius.
        ry: f32,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// `<circle>` primitive.
    Circle {
        /// Center X coordinate.
        cx: f32,
        /// Center Y coordinate.
        cy: f32,
        /// Radius.
        r: f32,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// `<ellipse>` primitive.
    Ellipse {
        /// Center X coordinate.
        cx: f32,
        /// Center Y coordinate.
        cy: f32,
        /// Horizontal radius.
        rx: f32,
        /// Vertical radius.
        ry: f32,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// `<line>` primitive.
    Line {
        /// Start X coordinate.
        x1: f32,
        /// Start Y coordinate.
        y1: f32,
        /// End X coordinate.
        x2: f32,
        /// End Y coordinate.
        y2: f32,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// Open `<polyline>` primitive.
    Polyline {
        /// Ordered vertex coordinates `[x, y]`.
        points: Vec<[f32; 2]>,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// Closed `<polygon>` primitive.
    Polygon {
        /// Ordered vertex coordinates `[x, y]`.
        points: Vec<[f32; 2]>,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// `<text>` primitive positioned at its baseline origin.
    Text {
        /// Baseline X coordinate.
        x: f32,
        /// Baseline Y coordinate.
        y: f32,
        /// UTF-8 text payload.
        text: String,
        /// Font size in user units.
        font_size: f32,
        /// Paint and stroke styling.
        style: SvgStyle,
    },
    /// Push a compositing group with opacity, local transform, and optional clip rect.
    PushGroup {
        /// Group opacity clamped to `0.0..=1.0`.
        opacity: f32,
        /// Transform multiplied onto the current CTM.
        transform: SvgTransform,
        /// Optional axis-aligned clip rect in current local coordinates.
        clip: Option<SvgClipRect>,
    },
    /// Pop the most recent [`SvgDrawCmd::PushGroup`].
    PopGroup,
}

/// Complete vector display list representing one `<svg>` subtree.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SvgDisplayList {
    /// Viewport width in CSS pixels.
    pub width: f32,
    /// Viewport height in CSS pixels.
    pub height: f32,
    /// Parsed `viewBox` attribute when present.
    pub view_box: Option<SvgViewBox>,
    /// Root transform combining `viewBox` + `preserveAspectRatio` and `<svg transform>`.
    pub root_transform: SvgTransform,
    /// Ordered draw and group-stack commands.
    pub commands: Vec<SvgDrawCmd>,
}

/// Sample a linear or radial gradient color at normalized parameter `t` (`0.0..=1.0`).
#[must_use]
pub fn sample_gradient_stops(stops: &[SvgGradientStop], t: f32) -> [u8; 4] {
    let Some(first) = stops.first() else {
        return [0, 0, 0, 0];
    };
    let clamped = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if stops.len() == 1 || clamped <= first.offset {
        return first.color;
    }
    for pair in stops.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if clamped <= b.offset {
            let span = (b.offset - a.offset).max(1e-6);
            let u = ((clamped - a.offset) / span).clamp(0.0, 1.0);
            let lerp = |c0: u8, c1: u8| -> u8 {
                let v = f32::from(c0) + (f32::from(c1) - f32::from(c0)) * u;
                v.round().clamp(0.0, 255.0) as u8
            };
            return [
                lerp(a.color[0], b.color[0]),
                lerp(a.color[1], b.color[1]),
                lerp(a.color[2], b.color[2]),
                lerp(a.color[3], b.color[3]),
            ];
        }
    }
    stops.last().map_or([0, 0, 0, 0], |s| s.color)
}
