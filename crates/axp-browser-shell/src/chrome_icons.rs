//! Crisp `24x24` stroke vector icons for browser chrome matching `Browsr-Studio.html`.

use vello_cpu::kurbo::{Affine, BezPath, Circle, RoundedRect, Shape};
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

/// Vector chrome icon identifiers from the Browsr `24x24` icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeIcon {
    /// Navigate back arrow.
    Back,
    /// Navigate forward arrow.
    Forward,
    /// Reload circular arrow.
    Reload,
    /// Filled privacy shield.
    Shield,
    /// Outlined privacy shield.
    ShieldOutline,
    /// Toggle vertical sidebar rail.
    SidebarToggle,
    /// Split active view into panes.
    SplitPane,
    /// Open a new tab (`+`).
    NewTab,
    /// Close tab or dismiss overlay (`×`).
    Close,
    /// Search magnifying glass.
    Search,
    /// Downward chevron.
    ChevronDown,
    /// Upward chevron.
    ChevronUp,
    /// Leftward chevron.
    ChevronLeft,
    /// Rightward chevron.
    ChevronRight,
    /// Stacked up/down chevrons.
    ChevronsUpDown,
    /// Settings gear.
    Settings,
    /// Light theme sun.
    Sun,
    /// Dark theme moon.
    Moon,
    /// Checkmark indicator.
    Check,
    /// Home house outline.
    Home,
    /// Globe / web indicator.
    Globe,
    /// Bookmark star.
    Star,
    /// Extensions puzzle piece.
    Puzzle,
    /// Horizontal overflow ellipsis.
    Ellipsis,
    /// Grid layout switcher.
    LayoutGrid,
    /// Open book / reading mode.
    BookOpen,
    /// Downloads arrow and tray.
    Download,
    /// Pin tab or panel.
    Pin,
    /// Wallpaper / mountain landscape.
    Mountain,
    /// Screenshot / camera.
    Camera,
    /// Open folder.
    FolderOpen,
    /// Text document / page.
    FileText,
    /// Activity / performance pulse.
    Activity,
    /// Horizontal adjustment sliders.
    SlidersHorizontal,
}

/// Build the canonical `24x24` `kurbo::BezPath` for `icon`.
#[must_use]
pub(crate) fn icon_path(icon: ChromeIcon) -> BezPath {
    match icon {
        ChromeIcon::Back => build_back(),
        ChromeIcon::Forward => build_forward(),
        ChromeIcon::Reload => build_reload(),
        ChromeIcon::Shield => build_shield(),
        ChromeIcon::ShieldOutline => build_shield_outline(),
        ChromeIcon::SidebarToggle => build_sidebar_toggle(),
        ChromeIcon::SplitPane => build_split_pane(),
        ChromeIcon::NewTab => build_new_tab(),
        ChromeIcon::Close => build_close(),
        ChromeIcon::Search => build_search(),
        ChromeIcon::ChevronDown => build_chevron_down(),
        ChromeIcon::ChevronUp => build_chevron_up(),
        ChromeIcon::ChevronLeft => build_chevron_left(),
        ChromeIcon::ChevronRight => build_chevron_right(),
        ChromeIcon::ChevronsUpDown => build_chevrons_up_down(),
        ChromeIcon::Settings => build_settings(),
        ChromeIcon::Sun => build_sun(),
        ChromeIcon::Moon => build_moon(),
        ChromeIcon::Check => build_check(),
        ChromeIcon::Home => build_home(),
        ChromeIcon::Globe => build_globe(),
        ChromeIcon::Star => build_star(),
        ChromeIcon::Puzzle => build_puzzle(),
        ChromeIcon::Ellipsis => build_ellipsis(),
        ChromeIcon::LayoutGrid => build_layout_grid(),
        ChromeIcon::BookOpen => build_book_open(),
        ChromeIcon::Download => build_download(),
        ChromeIcon::Pin => build_pin(),
        ChromeIcon::Mountain => build_mountain(),
        ChromeIcon::Camera => build_camera(),
        ChromeIcon::FolderOpen => build_folder_open(),
        ChromeIcon::FileText => build_file_text(),
        ChromeIcon::Activity => build_activity(),
        ChromeIcon::SlidersHorizontal => build_sliders_horizontal(),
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

fn build_chevrons_up_down() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((7.0, 15.0));
    p.line_to((12.0, 20.0));
    p.line_to((17.0, 15.0));
    p.move_to((7.0, 9.0));
    p.line_to((12.0, 4.0));
    p.line_to((17.0, 9.0));
    p
}

fn build_chevron_up() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((18.0, 15.0));
    p.line_to((12.0, 9.0));
    p.line_to((6.0, 15.0));
    p
}

fn build_chevron_left() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((15.0, 18.0));
    p.line_to((9.0, 12.0));
    p.line_to((15.0, 6.0));
    p
}

fn build_globe() -> BezPath {
    let mut p = Circle::new((12.0, 12.0), 10.0).to_path(ICON_TOLERANCE);
    p.move_to((12.0, 2.0));
    p.curve_to((6.7, 7.57), (6.7, 16.43), (12.0, 22.0));
    p.curve_to((17.3, 16.43), (17.3, 7.57), (12.0, 2.0));
    p.move_to((2.0, 12.0));
    p.line_to((22.0, 12.0));
    p
}

fn build_star() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((11.53, 2.29));
    p.curve_to((11.61, 2.11), (11.8, 2.0), (12.0, 2.0));
    p.curve_to((12.2, 2.0), (12.39, 2.11), (12.47, 2.29));
    p.line_to((14.79, 6.97));
    p.curve_to((15.09, 7.6), (15.69, 8.03), (16.38, 8.13));
    p.line_to((21.55, 8.89));
    p.curve_to((21.75, 8.92), (21.91, 9.06), (21.97, 9.25));
    p.curve_to((22.04, 9.44), (21.98, 9.65), (21.84, 9.79));
    p.line_to((18.1, 13.43));
    p.curve_to((17.6, 13.92), (17.38, 14.62), (17.49, 15.31));
    p.line_to((18.38, 20.45));
    p.curve_to((18.41, 20.65), (18.33, 20.85), (18.16, 20.97));
    p.curve_to((18.0, 21.09), (17.78, 21.11), (17.6, 21.01));
    p.line_to((12.99, 18.58));
    p.curve_to((12.37, 18.26), (11.63, 18.26), (11.01, 18.58));
    p.line_to((6.4, 21.01));
    p.curve_to((6.22, 21.1), (6.0, 21.09), (5.84, 20.97));
    p.curve_to((5.67, 20.85), (5.59, 20.65), (5.63, 20.45));
    p.line_to((6.51, 15.31));
    p.curve_to((6.63, 14.62), (6.4, 13.92), (5.9, 13.43));
    p.line_to((2.16, 9.79));
    p.curve_to((2.01, 9.65), (1.96, 9.44), (2.02, 9.25));
    p.curve_to((2.09, 9.06), (2.25, 8.92), (2.45, 8.89));
    p.line_to((7.62, 8.13));
    p.curve_to((8.31, 8.03), (8.91, 7.6), (9.22, 6.97));
    p.close_path();
    p
}

fn build_puzzle() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((15.39, 4.39));
    p.curve_to((15.65, 4.65), (16.02, 4.74), (16.37, 4.65));
    p.curve_to((16.72, 4.55), (16.99, 4.27), (17.07, 3.92));
    p.curve_to((17.36, 2.73), (18.48, 1.91), (19.7, 2.01));
    p.curve_to((20.92, 2.1), (21.9, 3.08), (21.99, 4.3));
    p.curve_to((22.09, 5.52), (21.27, 6.65), (20.08, 6.93));
    p.curve_to((19.73, 7.02), (19.45, 7.28), (19.35, 7.63));
    p.curve_to((19.26, 7.98), (19.35, 8.36), (19.61, 8.61));
    p.line_to((21.29, 10.29));
    p.curve_to((21.75, 10.75), (22.0, 11.36), (22.0, 12.0));
    p.curve_to((22.0, 12.64), (21.75, 13.25), (21.29, 13.71));
    p.line_to((19.61, 15.39));
    p.curve_to((19.35, 15.65), (18.98, 15.74), (18.63, 15.65));
    p.curve_to((18.28, 15.55), (18.01, 15.27), (17.93, 14.92));
    p.curve_to((17.64, 13.73), (16.52, 12.91), (15.3, 13.01));
    p.curve_to((14.08, 13.1), (13.1, 14.08), (13.01, 15.3));
    p.curve_to((12.91, 16.52), (13.73, 17.65), (14.92, 17.93));
    p.curve_to((15.27, 18.02), (15.55, 18.28), (15.65, 18.63));
    p.curve_to((15.74, 18.98), (15.65, 19.36), (15.39, 19.61));
    p.line_to((13.71, 21.29));
    p.curve_to((13.25, 21.75), (12.64, 22.0), (12.0, 22.0));
    p.curve_to((11.36, 22.0), (10.75, 21.75), (10.29, 21.29));
    p.line_to((8.61, 19.61));
    p.curve_to((8.35, 19.35), (7.98, 19.26), (7.63, 19.35));
    p.curve_to((7.28, 19.45), (7.01, 19.73), (6.93, 20.08));
    p.curve_to((6.64, 21.27), (5.52, 22.09), (4.3, 21.99));
    p.curve_to((3.08, 21.9), (2.1, 20.92), (2.01, 19.7));
    p.curve_to((1.91, 18.48), (2.73, 17.35), (3.92, 17.07));
    p.curve_to((4.27, 16.98), (4.55, 16.72), (4.65, 16.37));
    p.curve_to((4.74, 16.02), (4.65, 15.64), (4.39, 15.39));
    p.line_to((2.71, 13.71));
    p.curve_to((2.25, 13.25), (2.0, 12.64), (2.0, 12.0));
    p.curve_to((2.0, 11.36), (2.25, 10.75), (2.71, 10.29));
    p.line_to((4.39, 8.61));
    p.curve_to((4.65, 8.35), (5.02, 8.26), (5.37, 8.35));
    p.curve_to((5.72, 8.45), (5.99, 8.73), (6.07, 9.08));
    p.curve_to((6.36, 10.27), (7.48, 11.09), (8.7, 10.99));
    p.curve_to((9.92, 10.9), (10.9, 9.92), (10.99, 8.7));
    p.curve_to((11.09, 7.48), (10.27, 6.35), (9.08, 6.07));
    p.curve_to((8.73, 5.98), (8.45, 5.72), (8.35, 5.37));
    p.curve_to((8.26, 5.02), (8.35, 4.64), (8.61, 4.39));
    p.line_to((10.29, 2.71));
    p.curve_to((10.75, 2.25), (11.36, 2.0), (12.0, 2.0));
    p.curve_to((12.64, 2.0), (13.25, 2.25), (13.71, 2.71));
    p.close_path();
    p
}

fn build_ellipsis() -> BezPath {
    let mut p = Circle::new((5.0, 12.0), 1.0).to_path(ICON_TOLERANCE);
    for cx in [12.0, 19.0] {
        let dot = Circle::new((cx, 12.0), 1.0).to_path(ICON_TOLERANCE);
        p.extend(dot.elements().iter().copied());
    }
    p
}

fn build_layout_grid() -> BezPath {
    let mut p = RoundedRect::new(3.0, 3.0, 10.0, 10.0, 1.0).to_path(ICON_TOLERANCE);
    for (x, y) in [(14.0, 3.0), (14.0, 14.0), (3.0, 14.0)] {
        let cell = RoundedRect::new(x, y, x + 7.0, y + 7.0, 1.0).to_path(ICON_TOLERANCE);
        p.extend(cell.elements().iter().copied());
    }
    p
}

fn build_book_open() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 7.0));
    p.line_to((12.0, 21.0));
    p.move_to((3.0, 18.0));
    p.curve_to((2.45, 18.0), (2.0, 17.55), (2.0, 17.0));
    p.line_to((2.0, 4.0));
    p.curve_to((2.0, 3.45), (2.45, 3.0), (3.0, 3.0));
    p.line_to((8.0, 3.0));
    p.curve_to((10.19, 3.0), (12.0, 4.81), (12.0, 7.0));
    p.curve_to((12.0, 4.81), (13.81, 3.0), (16.0, 3.0));
    p.line_to((21.0, 3.0));
    p.curve_to((21.55, 3.0), (22.0, 3.45), (22.0, 4.0));
    p.line_to((22.0, 17.0));
    p.curve_to((22.0, 17.55), (21.55, 18.0), (21.0, 18.0));
    p.line_to((15.0, 18.0));
    p.curve_to((13.35, 18.0), (12.0, 19.35), (12.0, 21.0));
    p.curve_to((12.0, 19.35), (10.65, 18.0), (9.0, 18.0));
    p.close_path();
    p
}

fn build_download() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 15.0));
    p.line_to((12.0, 3.0));
    p.move_to((21.0, 15.0));
    p.line_to((21.0, 19.0));
    p.curve_to((21.0, 20.1), (20.1, 21.0), (19.0, 21.0));
    p.line_to((5.0, 21.0));
    p.curve_to((3.9, 21.0), (3.0, 20.1), (3.0, 19.0));
    p.line_to((3.0, 15.0));
    p.move_to((7.0, 10.0));
    p.line_to((12.0, 15.0));
    p.line_to((17.0, 10.0));
    p
}

fn build_pin() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 17.0));
    p.line_to((12.0, 22.0));
    p.move_to((9.0, 10.76));
    p.curve_to((9.0, 11.52), (8.57, 12.21), (7.89, 12.55));
    p.line_to((6.11, 13.45));
    p.curve_to((5.43, 13.79), (5.0, 14.48), (5.0, 15.24));
    p.line_to((5.0, 16.0));
    p.curve_to((5.0, 16.55), (5.45, 17.0), (6.0, 17.0));
    p.line_to((18.0, 17.0));
    p.curve_to((18.55, 17.0), (19.0, 16.55), (19.0, 16.0));
    p.line_to((19.0, 15.24));
    p.curve_to((19.0, 14.48), (18.57, 13.79), (17.89, 13.45));
    p.line_to((16.11, 12.55));
    p.curve_to((15.43, 12.21), (15.0, 11.52), (15.0, 10.76));
    p.line_to((15.0, 7.0));
    p.curve_to((15.0, 6.45), (15.45, 6.0), (16.0, 6.0));
    p.curve_to((17.1, 6.0), (18.0, 5.1), (18.0, 4.0));
    p.curve_to((18.0, 2.9), (17.1, 2.0), (16.0, 2.0));
    p.line_to((8.0, 2.0));
    p.curve_to((6.9, 2.0), (6.0, 2.9), (6.0, 4.0));
    p.curve_to((6.0, 5.1), (6.9, 6.0), (8.0, 6.0));
    p.curve_to((8.55, 6.0), (9.0, 6.45), (9.0, 7.0));
    p.close_path();
    p
}

fn build_mountain() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((8.0, 3.0));
    p.line_to((12.0, 11.0));
    p.line_to((17.0, 6.0));
    p.line_to((22.0, 21.0));
    p.line_to((2.0, 21.0));
    p.close_path();
    p
}

fn build_camera() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((14.0, 4.0));
    p.curve_to((14.73, 4.0), (15.41, 4.4), (15.76, 5.05));
    p.line_to((16.24, 5.95));
    p.curve_to((16.59, 6.6), (17.27, 7.0), (18.0, 7.0));
    p.line_to((20.0, 7.0));
    p.curve_to((21.1, 7.0), (22.0, 7.9), (22.0, 9.0));
    p.line_to((22.0, 18.0));
    p.curve_to((22.0, 19.1), (21.1, 20.0), (20.0, 20.0));
    p.line_to((4.0, 20.0));
    p.curve_to((2.9, 20.0), (2.0, 19.1), (2.0, 18.0));
    p.line_to((2.0, 9.0));
    p.curve_to((2.0, 7.9), (2.9, 7.0), (4.0, 7.0));
    p.line_to((6.0, 7.0));
    p.curve_to((6.73, 7.0), (7.41, 6.6), (7.76, 5.95));
    p.line_to((8.25, 5.05));
    p.curve_to((8.59, 4.4), (9.27, 4.0), (10.0, 4.0));
    p.close_path();
    let lens = Circle::new((12.0, 13.0), 3.0).to_path(ICON_TOLERANCE);
    p.extend(lens.elements().iter().copied());
    p
}

fn build_folder_open() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((6.0, 14.0));
    p.line_to((7.5, 11.1));
    p.curve_to((7.83, 10.44), (8.5, 10.02), (9.24, 10.0));
    p.line_to((20.0, 10.0));
    p.curve_to((20.62, 10.0), (21.2, 10.29), (21.58, 10.77));
    p.curve_to((21.96, 11.26), (22.09, 11.9), (21.94, 12.5));
    p.line_to((20.4, 18.5));
    p.curve_to((20.17, 19.39), (19.36, 20.01), (18.45, 20.0));
    p.line_to((4.0, 20.0));
    p.curve_to((2.9, 20.0), (2.0, 19.1), (2.0, 18.0));
    p.line_to((2.0, 5.0));
    p.curve_to((2.0, 3.9), (2.9, 3.0), (4.0, 3.0));
    p.line_to((7.9, 3.0));
    p.curve_to((8.58, 2.99), (9.22, 3.33), (9.59, 3.9));
    p.line_to((10.4, 5.1));
    p.curve_to((10.77, 5.66), (11.4, 6.0), (12.07, 6.0));
    p.line_to((18.0, 6.0));
    p.curve_to((19.1, 6.0), (20.0, 6.9), (20.0, 8.0));
    p.line_to((20.0, 10.0));
    p
}

fn build_file_text() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((6.0, 22.0));
    p.curve_to((4.9, 22.0), (4.0, 21.1), (4.0, 20.0));
    p.line_to((4.0, 4.0));
    p.curve_to((4.0, 2.9), (4.9, 2.0), (6.0, 2.0));
    p.line_to((14.0, 2.0));
    p.curve_to((14.64, 2.0), (15.25, 2.25), (15.7, 2.71));
    p.line_to((19.29, 6.29));
    p.curve_to((19.75, 6.75), (20.0, 7.36), (20.0, 8.0));
    p.line_to((20.0, 20.0));
    p.curve_to((20.0, 21.1), (19.1, 22.0), (18.0, 22.0));
    p.close_path();
    p.move_to((14.0, 2.0));
    p.line_to((14.0, 7.0));
    p.curve_to((14.0, 7.55), (14.45, 8.0), (15.0, 8.0));
    p.line_to((20.0, 8.0));
    p.move_to((10.0, 9.0));
    p.line_to((8.0, 9.0));
    p.move_to((16.0, 13.0));
    p.line_to((8.0, 13.0));
    p.move_to((16.0, 17.0));
    p.line_to((8.0, 17.0));
    p
}

fn build_activity() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((22.0, 12.0));
    p.line_to((19.52, 12.0));
    p.curve_to((18.62, 12.0), (17.83, 12.6), (17.59, 13.46));
    p.line_to((15.24, 21.82));
    p.curve_to((15.21, 21.93), (15.11, 22.0), (15.0, 22.0));
    p.curve_to((14.89, 22.0), (14.79, 21.93), (14.76, 21.82));
    p.line_to((9.24, 2.18));
    p.curve_to((9.21, 2.07), (9.11, 2.0), (9.0, 2.0));
    p.curve_to((8.89, 2.0), (8.79, 2.07), (8.76, 2.18));
    p.line_to((6.41, 10.54));
    p.curve_to((6.17, 11.4), (5.38, 12.0), (4.49, 12.0));
    p.line_to((2.0, 12.0));
    p
}

fn build_shield_outline() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((20.0, 13.0));
    p.curve_to((20.0, 18.0), (16.5, 20.5), (12.34, 21.95));
    p.curve_to((12.12, 22.02), (11.89, 22.02), (11.67, 21.94));
    p.curve_to((7.5, 20.5), (4.0, 18.0), (4.0, 13.0));
    p.line_to((4.0, 6.0));
    p.curve_to((4.0, 5.45), (4.45, 5.0), (5.0, 5.0));
    p.curve_to((7.0, 5.0), (9.5, 3.8), (11.24, 2.28));
    p.curve_to((11.68, 1.91), (12.32, 1.91), (12.76, 2.28));
    p.curve_to((14.51, 3.81), (17.0, 5.0), (19.0, 5.0));
    p.curve_to((19.55, 5.0), (20.0, 5.45), (20.0, 6.0));
    p.close_path();
    p
}

fn build_sliders_horizontal() -> BezPath {
    let mut p = BezPath::new();
    for (x1, y1, x2, y2) in [
        (10.0, 5.0, 3.0, 5.0),
        (12.0, 19.0, 3.0, 19.0),
        (14.0, 3.0, 14.0, 7.0),
        (16.0, 17.0, 16.0, 21.0),
        (21.0, 12.0, 12.0, 12.0),
        (21.0, 19.0, 16.0, 19.0),
        (21.0, 5.0, 14.0, 5.0),
        (8.0, 10.0, 8.0, 14.0),
        (8.0, 12.0, 3.0, 12.0),
    ] {
        p.move_to((x1, y1));
        p.line_to((x2, y2));
    }
    p
}
