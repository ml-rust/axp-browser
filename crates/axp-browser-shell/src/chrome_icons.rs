//! Crisp `24x24` stroke vector icons for browser chrome matching `Browsr-Studio.html`.

use vello_cpu::kurbo::{Affine, BezPath, Circle, Shape};
use vello_cpu::peniko::Fill;

use crate::chrome_vector::VectorPainter;

const ICON_VIEWBOX: f64 = 24.0;
const ICON_TOLERANCE: f64 = 0.1;
const LOGO_VIEWBOX_MIN_X: f64 = 52.5;
const LOGO_VIEWBOX_MIN_Y: f64 = 31.0;
const LOGO_VIEWBOX_SIZE: f64 = 360.0;
const LOGO_BOWL_RGBA: [u8; 4] = [0x02, 0x7c, 0x92, 0xff];
const LOGO_TURN_RGBA: [u8; 4] = [0x08, 0xdb, 0xa1, 0xff];
const LOGO_STEM_RGBA: [u8; 4] = [0x21, 0xf2, 0xbd, 0xff];

/// Vector chrome icon identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChromeIcon {
    Back,
    Forward,
    Reload,
    Shield,
    SidebarToggle,
    SplitPane,
    NewTab,
    Close,
    Search,
    ChevronDown,
    ChevronRight,
    Settings,
    Sun,
    Moon,
    Check,
    Home,
}

/// Build the canonical `24x24` `kurbo::BezPath` for `icon`.
#[must_use]
pub(crate) fn icon_path(icon: ChromeIcon) -> BezPath {
    match icon {
        ChromeIcon::Back => build_back(),
        ChromeIcon::Forward => build_forward(),
        ChromeIcon::Reload => build_reload(),
        ChromeIcon::Shield => build_shield(),
        ChromeIcon::SidebarToggle => build_sidebar_toggle(),
        ChromeIcon::SplitPane => build_split_pane(),
        ChromeIcon::NewTab => build_new_tab(),
        ChromeIcon::Close => build_close(),
        ChromeIcon::Search => build_search(),
        ChromeIcon::ChevronDown => build_chevron_down(),
        ChromeIcon::ChevronRight => build_chevron_right(),
        ChromeIcon::Settings => build_settings(),
        ChromeIcon::Sun => build_sun(),
        ChromeIcon::Moon => build_moon(),
        ChromeIcon::Check => build_check(),
        ChromeIcon::Home => build_home(),
    }
}

/// Draw `icon` centered at `(cx, cy)` scaled to `size` pixels.
pub(crate) fn draw_icon(
    painter: &mut VectorPainter,
    icon: ChromeIcon,
    cx: f64,
    cy: f64,
    size: f64,
    stroke_w: f64,
    color: [u8; 4],
) {
    if size <= 0.0 || stroke_w <= 0.0 || color[3] == 0 {
        return;
    }
    let scale = size / ICON_VIEWBOX;
    let half = ICON_VIEWBOX * 0.5;
    let mut path = icon_path(icon);
    let xform =
        Affine::translate((cx, cy)) * Affine::scale(scale) * Affine::translate((-half, -half));
    path.apply_affine(xform);
    painter.stroke_path(&path, stroke_w, color);
}

fn build_back() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((19.0, 12.0));
    p.line_to((5.0, 12.0));
    p.move_to((12.0, 19.0));
    p.line_to((5.0, 12.0));
    p.line_to((12.0, 5.0));
    p
}

fn build_forward() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((5.0, 12.0));
    p.line_to((19.0, 12.0));
    p.move_to((12.0, 5.0));
    p.line_to((19.0, 12.0));
    p.line_to((12.0, 19.0));
    p
}

fn build_reload() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((20.0, 12.0));
    p.curve_to((20.0, 16.42), (16.42, 20.0), (12.0, 20.0));
    p.curve_to((7.58, 20.0), (4.0, 16.42), (4.0, 12.0));
    p.curve_to((4.0, 7.58), (7.58, 4.0), (12.0, 4.0));
    p.curve_to((14.6, 4.0), (16.9, 5.2), (18.4, 7.2));
    p.move_to((18.8, 3.8));
    p.line_to((18.8, 7.8));
    p.line_to((14.8, 7.8));
    p
}

fn build_shield() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 3.0));
    p.line_to((19.5, 6.0));
    p.line_to((19.5, 11.8));
    p.curve_to((19.5, 16.1), (16.3, 19.6), (12.0, 21.0));
    p.curve_to((7.7, 19.6), (4.5, 16.1), (4.5, 11.8));
    p.line_to((4.5, 6.0));
    p.close_path();
    p.move_to((9.2, 12.0));
    p.line_to((11.2, 14.0));
    p.line_to((15.0, 10.0));
    p
}

fn build_sidebar_toggle() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((5.0, 5.0));
    p.line_to((19.0, 5.0));
    p.line_to((20.0, 6.0));
    p.line_to((20.0, 18.0));
    p.line_to((19.0, 19.0));
    p.line_to((5.0, 19.0));
    p.line_to((4.0, 18.0));
    p.line_to((4.0, 6.0));
    p.close_path();
    p.move_to((9.5, 5.0));
    p.line_to((9.5, 19.0));
    p
}

fn build_split_pane() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((5.0, 5.0));
    p.line_to((19.0, 5.0));
    p.line_to((20.0, 6.0));
    p.line_to((20.0, 18.0));
    p.line_to((19.0, 19.0));
    p.line_to((5.0, 19.0));
    p.line_to((4.0, 18.0));
    p.line_to((4.0, 6.0));
    p.close_path();
    p.move_to((12.0, 5.0));
    p.line_to((12.0, 19.0));
    p
}

fn build_new_tab() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 5.0));
    p.line_to((12.0, 19.0));
    p.move_to((5.0, 12.0));
    p.line_to((19.0, 12.0));
    p
}

fn build_close() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((6.0, 6.0));
    p.line_to((18.0, 18.0));
    p.move_to((18.0, 6.0));
    p.line_to((6.0, 18.0));
    p
}

fn build_search() -> BezPath {
    let mut p = Circle::new((11.0, 11.0), 6.5).to_path(ICON_TOLERANCE);
    p.move_to((15.8, 15.8));
    p.line_to((20.0, 20.0));
    p
}

fn build_chevron_down() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((6.0, 9.0));
    p.line_to((12.0, 15.0));
    p.line_to((18.0, 9.0));
    p
}

fn build_chevron_right() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((9.0, 6.0));
    p.line_to((15.0, 12.0));
    p.line_to((9.0, 18.0));
    p
}

fn build_settings() -> BezPath {
    let mut p = Circle::new((12.0, 12.0), 3.2).to_path(ICON_TOLERANCE);
    let outer = Circle::new((12.0, 12.0), 7.2).to_path(ICON_TOLERANCE);
    p.extend(outer.elements().iter().copied());
    for i in 0..8u8 {
        let angle = f64::from(i) * std::f64::consts::FRAC_PI_4;
        let (sin, cos) = angle.sin_cos();
        p.move_to((12.0 + cos * 7.2, 12.0 + sin * 7.2));
        p.line_to((12.0 + cos * 9.8, 12.0 + sin * 9.8));
    }
    p
}

fn build_sun() -> BezPath {
    let mut p = Circle::new((12.0, 12.0), 4.2).to_path(ICON_TOLERANCE);
    for i in 0..8u8 {
        let angle = f64::from(i) * std::f64::consts::FRAC_PI_4;
        let (sin, cos) = angle.sin_cos();
        p.move_to((12.0 + cos * 7.0, 12.0 + sin * 7.0));
        p.line_to((12.0 + cos * 9.6, 12.0 + sin * 9.6));
    }
    p
}

fn build_moon() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((19.5, 14.5));
    p.curve_to((18.3, 18.0), (14.9, 20.4), (11.1, 20.0));
    p.curve_to((6.7, 19.6), (3.5, 15.7), (4.0, 11.3));
    p.curve_to((4.3, 8.2), (6.4, 5.6), (9.3, 4.5));
    p.curve_to((8.2, 7.6), (9.2, 11.2), (11.9, 13.2));
    p.curve_to((14.1, 14.8), (17.0, 15.2), (19.5, 14.5));
    p.close_path();
    p
}

fn build_check() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((5.0, 12.5));
    p.line_to((10.0, 17.5));
    p.line_to((19.0, 7.0));
    p
}

/// Draw the official 3-path Browsr Flow logo centered at `(cx, cy)` scaled to `size` pixels.
pub(crate) fn draw_browsr_logo(painter: &mut VectorPainter, cx: f64, cy: f64, size: f64) {
    if size <= 0.0 || !size.is_finite() {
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
    painter.fill_path(&bowl, Fill::EvenOdd, LOGO_BOWL_RGBA);

    let mut turn = build_logo_turn();
    turn.apply_affine(xform);
    painter.fill_path(&turn, Fill::EvenOdd, LOGO_TURN_RGBA);

    let mut stem = build_logo_stem();
    stem.apply_affine(xform);
    painter.fill_path(&stem, Fill::EvenOdd, LOGO_STEM_RGBA);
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

fn build_home() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((3.0, 10.5));
    p.line_to((12.0, 3.0));
    p.line_to((21.0, 10.5));
    p.move_to((5.5, 9.5));
    p.line_to((5.5, 20.0));
    p.line_to((18.5, 20.0));
    p.line_to((18.5, 9.5));
    p.move_to((10.0, 20.0));
    p.line_to((10.0, 14.0));
    p.line_to((14.0, 14.0));
    p.line_to((14.0, 20.0));
    p
}
