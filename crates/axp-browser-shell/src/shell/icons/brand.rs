//! Official 6-gradient Browsr Flow brand mark matching `design/prototype/browsr/assets/browsr.svg`.

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Point};
use vello_cpu::peniko::{Fill, Gradient};

use crate::shell::vector::VectorPainter;

const LOGO_VIEWBOX_MIN_X: f64 = 52.5;
const LOGO_VIEWBOX_MIN_Y: f64 = 31.0;
const LOGO_VIEWBOX_SIZE: f64 = 360.0;

fn rgba(r: u8, g: u8, b: u8, a: u8) -> AlphaColor<Srgb> {
    AlphaColor::<Srgb>::from_rgba8(r, g, b, a)
}

fn linear(xform: Affine, p0: (f64, f64), p1: (f64, f64)) -> Gradient {
    Gradient::new_linear(
        xform * Point::new(p0.0, p0.1),
        xform * Point::new(p1.0, p1.1),
    )
}

fn radial(xform: Affine, scale: f64, center: (f64, f64), radius: f64) -> Gradient {
    Gradient::new_radial(
        xform * Point::new(center.0, center.1),
        (radius * scale) as f32,
    )
}

/// Draw the official 6-gradient Browsr Flow logo centered at `(cx, cy)` scaled to `size` pixels.
pub(crate) fn draw_browsr_logo(painter: &mut VectorPainter, cx: f64, cy: f64, size: f64) {
    if size <= 0.0 || !size.is_finite() {
        return;
    }
    if painter.record_brand_logo(cx, cy, size) {
        return;
    }
    let scale = size / LOGO_VIEWBOX_SIZE;
    let center_x = LOGO_VIEWBOX_MIN_X + LOGO_VIEWBOX_SIZE * 0.5;
    let center_y = LOGO_VIEWBOX_MIN_Y + LOGO_VIEWBOX_SIZE * 0.5;
    let xform = Affine::translate((cx, cy))
        * Affine::scale(scale)
        * Affine::translate((-center_x, -center_y));

    let mut bowl = build_logo_bowl();
    bowl.apply_affine(xform);
    let bowl_grad = radial(xform, scale, (276.0, 276.0), (170.0_f64 * 121.0).sqrt()).with_stops([
        (0.0, rgba(0x02, 0xac, 0xb6, 0xff)),
        (0.38, rgba(0x02, 0x7c, 0x92, 0xff)),
        (0.73, rgba(0x03, 0x53, 0x6e, 0xff)),
        (1.0, rgba(0x00, 0x35, 0x4b, 0xff)),
    ]);
    let depth_grad = linear(xform, (268.0, 194.0), (262.0, 303.0)).with_stops([
        (0.0, rgba(0x00, 0x2d, 0x2a, 0xde)),
        (0.39, rgba(0x00, 0x3f, 0x3b, 0x5c)),
        (0.85, rgba(0x00, 0x3f, 0x3b, 0x00)),
    ]);
    painter.fill_path_gradient(&bowl, Fill::EvenOdd, bowl_grad);
    painter.fill_path_gradient(&bowl, Fill::EvenOdd, depth_grad);

    let mut turn = build_logo_turn();
    turn.apply_affine(xform);
    let turn_grad = linear(xform, (178.0, 186.0), (331.0, 163.0)).with_stops([
        (0.0, rgba(0x00, 0x4e, 0x49, 0xff)),
        (0.15, rgba(0x00, 0x98, 0x68, 0xff)),
        (0.33, rgba(0x08, 0xdb, 0xa1, 0xff)),
        (0.60, rgba(0x22, 0xf2, 0xb8, 0xff)),
        (1.0, rgba(0x52, 0xfb, 0xbd, 0xff)),
    ]);
    let edge_grad = linear(xform, (309.0, 166.0), (303.0, 263.0)).with_stops([
        (0.0, rgba(0x00, 0xef, 0xb7, 0x00)),
        (0.53, rgba(0x00, 0xd9, 0xa0, 0xa1)),
        (1.0, rgba(0x00, 0x89, 0x71, 0xff)),
    ]);
    painter.fill_path_gradient(&turn, Fill::EvenOdd, turn_grad);
    painter.fill_path_gradient(&turn, Fill::EvenOdd, edge_grad);

    let mut stem = build_logo_stem();
    stem.apply_affine(xform);
    let stem_grad = linear(xform, (180.0, 45.0), (110.0, 274.0)).with_stops([
        (0.0, rgba(0x57, 0xfa, 0xc9, 0xff)),
        (0.23, rgba(0x21, 0xf2, 0xbd, 0xff)),
        (0.58, rgba(0x0a, 0xdf, 0xbd, 0xff)),
        (1.0, rgba(0x00, 0xbb, 0xa9, 0xff)),
    ]);
    let light_grad = radial(xform, scale, (191.0, 208.0), (78.0_f64 * 142.0).sqrt()).with_stops([
        (0.0, rgba(0x1d, 0xfd, 0xc0, 0xde)),
        (1.0, rgba(0x1d, 0xfd, 0xc0, 0x00)),
    ]);
    painter.fill_path_gradient(&stem, Fill::EvenOdd, stem_grad);
    painter.fill_path_gradient(&stem, Fill::EvenOdd, light_grad);
}

/// Rasterize the Browsr Flow logo into a premultiplied `tile_dim x tile_dim` RGBA8 buffer.
#[must_use]
pub(crate) fn rasterize_browsr_logo_premul_rgba(tile_dim: u32, size_px: f64) -> Vec<u8> {
    let mut painter = VectorPainter::new(tile_dim, tile_dim);
    let center = f64::from(tile_dim) * 0.5;
    draw_browsr_logo(&mut painter, center, center, size_px);
    let mut rgba = painter.render_to_rgba();
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
        }
    }
    rgba
}

/// Rasterize the Browsr Flow logo into a `64x64` transparent RGBA8 window icon.
#[must_use]
pub(crate) fn build_browsr_window_icon() -> Option<winit::window::Icon> {
    const ICON_DIM: u32 = 64;
    let mut painter = VectorPainter::new(ICON_DIM, ICON_DIM);
    draw_browsr_logo(&mut painter, 32.0, 32.0, 58.0);
    let rgba = painter.render_to_rgba();
    winit::window::Icon::from_rgba(rgba, ICON_DIM, ICON_DIM).ok()
}

fn build_logo_bowl() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((105.0, 279.0));
    p.line_to((110.0, 168.0));
    p.line_to((198.0, 162.0));
    p.curve_to((260.0, 162.0), (359.0, 185.0), (360.0, 254.0));
    p.curve_to((360.0, 325.0), (306.0, 378.0), (230.0, 378.0));
    p.curve_to((160.0, 378.0), (105.0, 343.0), (105.0, 279.0));
    p.close_path();
    p.move_to((181.0, 218.0));
    p.curve_to((198.0, 208.0), (216.0, 204.0), (233.0, 204.0));
    p.curve_to((263.0, 204.0), (282.0, 226.0), (282.0, 257.0));
    p.curve_to((282.0, 287.0), (260.0, 310.0), (230.0, 310.0));
    p.curve_to((201.0, 310.0), (181.0, 289.0), (181.0, 260.0));
    p.close_path();
    p
}

fn build_logo_turn() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((180.5, 218.3));
    p.line_to((180.5, 146.0));
    p.curve_to((208.0, 134.0), (228.0, 131.0), (242.0, 131.0));
    p.curve_to((309.0, 131.0), (360.0, 182.0), (360.0, 254.0));
    p.line_to((360.0, 260.0));
    p.curve_to((353.0, 222.0), (312.0, 198.0), (267.0, 198.0));
    p.curve_to((234.0, 198.0), (202.0, 206.0), (180.5, 218.3));
    p.close_path();
    p
}

fn build_logo_stem() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((105.0, 279.0));
    p.line_to((106.0, 99.0));
    p.curve_to((106.0, 68.0), (131.0, 44.0), (162.0, 44.0));
    p.curve_to((185.0, 44.0), (202.0, 60.0), (202.0, 84.0));
    p.line_to((202.0, 135.0));
    p.curve_to((202.0, 196.0), (113.0, 235.0), (107.0, 299.0));
    p.quad_to((105.0, 291.0), (105.0, 279.0));
    p.close_path();
    p
}
