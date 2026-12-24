//! Extended Lucide `24x24` stroke vector icon paths for Settings, Library, DevTools, Agents, and Overlays.

use vello_cpu::kurbo::{BezPath, Circle, RoundedRect, Shape};

use super::icon_enum::ICON_TOLERANCE;

fn extend_shape(path: &mut BezPath, shape: impl Shape) {
    let sp = shape.to_path(ICON_TOLERANCE);
    path.extend(sp.elements().iter().copied());
}

pub(super) fn build_palette() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 22.0));
    p.curve_to((6.477, 22.0), (2.0, 17.523), (2.0, 12.0));
    p.curve_to((2.0, 6.477), (6.477, 2.0), (12.0, 2.0));
    p.curve_to((17.523, 2.0), (22.0, 6.029), (22.0, 11.0));
    p.curve_to((22.0, 13.761), (19.761, 16.0), (17.0, 16.0));
    p.line_to((14.75, 16.0));
    p.curve_to((14.087, 16.0), (13.481, 16.375), (13.185, 16.967));
    p.curve_to((12.888, 17.56), (12.952, 18.27), (13.35, 18.8));
    p.line_to((13.65, 19.2));
    p.curve_to((14.048, 19.73), (14.112, 20.44), (13.815, 21.033));
    p.curve_to((13.519, 21.625), (12.913, 22.0), (12.25, 22.0));
    p.close_path();
    extend_shape(&mut p, Circle::new((13.5, 6.5), 0.5));
    extend_shape(&mut p, Circle::new((17.5, 10.5), 0.5));
    extend_shape(&mut p, Circle::new((6.5, 12.5), 0.5));
    extend_shape(&mut p, Circle::new((8.5, 7.5), 0.5));
    p
}

pub(super) fn build_sidebar() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(3.0, 3.0, 21.0, 21.0, 2.0));
    p.move_to((9.0, 3.0));
    p.line_to((9.0, 21.0));
    p
}

pub(super) fn build_users() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((16.0, 21.0));
    p.line_to((16.0, 19.0));
    p.curve_to((16.0, 16.791), (14.209, 15.0), (12.0, 15.0));
    p.line_to((6.0, 15.0));
    p.curve_to((3.791, 15.0), (2.0, 16.791), (2.0, 19.0));
    p.line_to((2.0, 21.0));
    p.move_to((16.0, 3.128));
    p.curve_to((17.764, 3.585), (18.996, 5.177), (18.996, 7.0));
    p.curve_to((18.996, 8.823), (17.764, 10.415), (16.0, 10.872));
    p.move_to((22.0, 21.0));
    p.line_to((22.0, 19.0));
    p.curve_to((21.999, 17.177), (20.765, 15.586), (19.0, 15.13));
    extend_shape(&mut p, Circle::new((9.0, 7.0), 4.0));
    p
}

pub(super) fn build_lock() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(3.0, 11.0, 21.0, 22.0, 2.0));
    p.move_to((7.0, 11.0));
    p.line_to((7.0, 7.0));
    p.curve_to((7.0, 4.239), (9.239, 2.0), (12.0, 2.0));
    p.curve_to((14.761, 2.0), (17.0, 4.239), (17.0, 7.0));
    p.line_to((17.0, 11.0));
    p
}

pub(super) fn build_cookie() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 2.0));
    p.curve_to((6.477, 2.0), (2.0, 6.477), (2.0, 12.0));
    p.curve_to((2.0, 17.523), (6.477, 22.0), (12.0, 22.0));
    p.curve_to((17.523, 22.0), (22.0, 17.523), (22.0, 12.0));
    p.curve_to((20.584, 12.436), (19.042, 12.053), (17.994, 11.006));
    p.curve_to((16.947, 9.958), (16.564, 8.416), (17.0, 7.0));
    p.curve_to((15.584, 7.436), (14.042, 7.053), (12.994, 6.006));
    p.curve_to((11.947, 4.958), (11.564, 3.416), (12.0, 2.0));
    p.move_to((8.5, 8.5));
    p.line_to((8.5, 8.51));
    p.move_to((16.0, 15.5));
    p.line_to((16.0, 15.51));
    p.move_to((12.0, 12.0));
    p.line_to((12.0, 12.01));
    p.move_to((11.0, 17.0));
    p.line_to((11.0, 17.01));
    p.move_to((7.0, 14.0));
    p.line_to((7.0, 14.01));
    p
}

pub(super) fn build_key() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((2.586, 17.414));
    p.curve_to((2.211, 17.789), (2.0, 18.298), (2.0, 18.828));
    p.line_to((2.0, 21.0));
    p.curve_to((2.0, 21.552), (2.448, 22.0), (3.0, 22.0));
    p.line_to((6.0, 22.0));
    p.curve_to((6.552, 22.0), (7.0, 21.552), (7.0, 21.0));
    p.line_to((7.0, 20.0));
    p.curve_to((7.0, 19.448), (7.448, 19.0), (8.0, 19.0));
    p.line_to((9.0, 19.0));
    p.curve_to((9.552, 19.0), (10.0, 18.552), (10.0, 18.0));
    p.line_to((10.0, 17.0));
    p.curve_to((10.0, 16.448), (10.448, 16.0), (11.0, 16.0));
    p.line_to((11.172, 16.0));
    p.curve_to((11.702, 16.0), (12.211, 15.789), (12.586, 15.414));
    p.line_to((13.4, 14.6));
    p.curve_to((16.262, 15.597), (19.434, 14.484), (21.044, 11.916));
    p.curve_to((22.655, 9.349), (22.278, 6.009), (20.134, 3.866));
    p.curve_to((17.991, 1.722), (14.651, 1.345), (12.084, 2.956));
    p.curve_to((9.516, 4.566), (8.403, 7.738), (9.4, 10.6));
    p.close_path();
    extend_shape(&mut p, Circle::new((16.5, 7.5), 0.5));
    p
}

pub(super) fn build_languages() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((5.0, 8.0));
    p.line_to((11.0, 14.0));
    p.move_to((4.0, 14.0));
    p.line_to((10.0, 8.0));
    p.line_to((12.0, 5.0));
    p.move_to((2.0, 5.0));
    p.line_to((14.0, 5.0));
    p.move_to((7.0, 2.0));
    p.line_to((8.0, 2.0));
    p.move_to((22.0, 22.0));
    p.line_to((17.0, 12.0));
    p.line_to((12.0, 22.0));
    p.move_to((14.0, 18.0));
    p.line_to((20.0, 18.0));
    p
}

pub(super) fn build_accessibility() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, Circle::new((16.0, 4.0), 1.0));
    p.move_to((18.0, 19.0));
    p.line_to((19.0, 12.0));
    p.line_to((13.0, 13.0));
    p.move_to((5.0, 8.0));
    p.line_to((8.0, 5.0));
    p.line_to((13.5, 8.0));
    p.line_to((11.14, 11.5));
    p.move_to((4.24, 14.5));
    p.curve_to((3.664, 16.386), (4.249, 18.434), (5.735, 19.73));
    p.curve_to((7.221, 21.026), (9.33, 21.328), (11.12, 20.5));
    p.move_to((13.76, 17.5));
    p.curve_to((14.336, 15.614), (13.751, 13.566), (12.265, 12.27));
    p.curve_to((10.779, 10.974), (8.67, 10.672), (6.88, 11.5));
    p
}

pub(super) fn build_gauge() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 14.0));
    p.line_to((16.0, 10.0));
    p.move_to((3.34, 19.0));
    p.curve_to((0.913, 14.797), (1.854, 9.459), (5.572, 6.339));
    p.curve_to((9.29, 3.22), (14.71, 3.22), (18.428, 6.339));
    p.curve_to((22.146, 9.459), (23.087, 14.797), (20.66, 19.0));
    p
}

pub(super) fn build_network() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(16.0, 16.0, 22.0, 22.0, 1.0));
    extend_shape(&mut p, RoundedRect::new(2.0, 16.0, 8.0, 22.0, 1.0));
    extend_shape(&mut p, RoundedRect::new(9.0, 2.0, 15.0, 8.0, 1.0));
    p.move_to((5.0, 16.0));
    p.line_to((5.0, 13.0));
    p.curve_to((5.0, 12.448), (5.448, 12.0), (6.0, 12.0));
    p.line_to((18.0, 12.0));
    p.curve_to((18.552, 12.0), (19.0, 12.448), (19.0, 13.0));
    p.line_to((19.0, 16.0));
    p.move_to((12.0, 12.0));
    p.line_to((12.0, 8.0));
    p
}

pub(super) fn build_sparkles() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((11.017, 2.814));
    p.curve_to((11.105, 2.341), (11.519, 1.998), (12.0, 1.998));
    p.curve_to((12.481, 1.998), (12.895, 2.341), (12.983, 2.814));
    p.line_to((14.034, 8.372));
    p.curve_to((14.187, 9.181), (14.819, 9.813), (15.628, 9.966));
    p.line_to((21.186, 11.017));
    p.curve_to((21.659, 11.105), (22.002, 11.519), (22.002, 12.0));
    p.curve_to((22.002, 12.481), (21.659, 12.895), (21.186, 12.983));
    p.line_to((15.628, 14.034));
    p.curve_to((14.819, 14.187), (14.187, 14.819), (14.034, 15.628));
    p.line_to((12.983, 21.186));
    p.curve_to((12.895, 21.659), (12.481, 22.002), (12.0, 22.002));
    p.curve_to((11.519, 22.002), (11.105, 21.659), (11.017, 21.186));
    p.line_to((9.966, 15.628));
    p.curve_to((9.813, 14.819), (9.181, 14.187), (8.372, 14.034));
    p.line_to((2.814, 12.983));
    p.curve_to((2.341, 12.895), (1.998, 12.481), (1.998, 12.0));
    p.curve_to((1.998, 11.519), (2.341, 11.105), (2.814, 11.017));
    p.line_to((8.372, 9.966));
    p.curve_to((9.181, 9.813), (9.813, 9.181), (9.966, 8.372));
    p.close_path();
    p.move_to((20.0, 2.0));
    p.line_to((20.0, 6.0));
    p.move_to((22.0, 4.0));
    p.line_to((18.0, 4.0));
    extend_shape(&mut p, Circle::new((4.0, 20.0), 2.0));
    p
}

pub(super) fn build_bot() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 8.0));
    p.line_to((12.0, 4.0));
    p.line_to((8.0, 4.0));
    extend_shape(&mut p, RoundedRect::new(4.0, 8.0, 20.0, 20.0, 2.0));
    p.move_to((2.0, 14.0));
    p.line_to((4.0, 14.0));
    p.move_to((20.0, 14.0));
    p.line_to((22.0, 14.0));
    p.move_to((15.0, 13.0));
    p.line_to((15.0, 15.0));
    p.move_to((9.0, 13.0));
    p.line_to((9.0, 15.0));
    p
}

pub(super) fn build_code() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((16.0, 18.0));
    p.line_to((22.0, 12.0));
    p.line_to((16.0, 6.0));
    p.move_to((8.0, 6.0));
    p.line_to((2.0, 12.0));
    p.line_to((8.0, 18.0));
    p
}

pub(super) fn build_rotate_ccw() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((3.0, 12.0));
    p.curve_to((3.0, 16.971), (7.029, 21.0), (12.0, 21.0));
    p.curve_to((16.971, 21.0), (21.0, 16.971), (21.0, 12.0));
    p.curve_to((21.0, 7.029), (16.971, 3.0), (12.0, 3.0));
    p.curve_to((9.484, 3.009), (7.069, 3.991), (5.26, 5.74));
    p.line_to((3.0, 8.0));
    p.move_to((3.0, 3.0));
    p.line_to((3.0, 8.0));
    p.line_to((8.0, 8.0));
    p
}

pub(super) fn build_bookmark() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((17.0, 3.0));
    p.curve_to((18.105, 3.0), (19.0, 3.895), (19.0, 5.0));
    p.line_to((19.0, 20.0));
    p.curve_to((19.0, 20.356), (18.81, 20.686), (18.502, 20.865));
    p.curve_to((18.194, 21.043), (17.813, 21.045), (17.504, 20.868));
    p.line_to((12.992, 18.29));
    p.curve_to((12.377, 17.939), (11.623, 17.939), (11.008, 18.29));
    p.line_to((6.496, 20.868));
    p.curve_to((6.187, 21.045), (5.806, 21.043), (5.498, 20.865));
    p.curve_to((5.19, 20.686), (5.0, 20.356), (5.0, 20.0));
    p.line_to((5.0, 5.0));
    p.curve_to((5.0, 3.895), (5.895, 3.0), (7.0, 3.0));
    p.close_path();
    p
}

pub(super) fn build_clock() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, Circle::new((12.0, 12.0), 10.0));
    p.move_to((12.0, 6.0));
    p.line_to((12.0, 12.0));
    p.line_to((16.0, 14.0));
    p
}

pub(super) fn build_credit_card() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(2.0, 5.0, 22.0, 19.0, 2.0));
    p.move_to((2.0, 10.0));
    p.line_to((22.0, 10.0));
    p
}

pub(super) fn build_layers() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.83, 2.18));
    p.curve_to((12.303, 1.94), (11.697, 1.94), (11.17, 2.18));
    p.line_to((2.6, 6.08));
    p.curve_to((2.237, 6.24), (2.003, 6.599), (2.003, 6.995));
    p.curve_to((2.003, 7.391), (2.237, 7.75), (2.6, 7.91));
    p.line_to((11.18, 11.82));
    p.curve_to((11.707, 12.06), (12.313, 12.06), (12.84, 11.82));
    p.line_to((21.42, 7.92));
    p.curve_to((21.783, 7.76), (22.017, 7.401), (22.017, 7.005));
    p.curve_to((22.017, 6.609), (21.783, 6.25), (21.42, 6.09));
    p.close_path();
    p.move_to((2.0, 12.0));
    p.curve_to((1.999, 12.391), (2.226, 12.746), (2.58, 12.91));
    p.line_to((11.18, 16.82));
    p.curve_to((11.704, 17.057), (12.306, 17.057), (12.83, 16.82));
    p.line_to((21.41, 12.92));
    p.curve_to((21.772, 12.757), (22.003, 12.397), (22.0, 12.0));
    p.move_to((2.0, 17.0));
    p.curve_to((1.999, 17.391), (2.226, 17.746), (2.58, 17.91));
    p.line_to((11.18, 21.82));
    p.curve_to((11.704, 22.057), (12.306, 22.057), (12.83, 21.82));
    p.line_to((21.41, 17.92));
    p.curve_to((21.772, 17.757), (22.003, 17.397), (22.0, 17.0));
    p
}

pub(super) fn build_folder() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((20.0, 20.0));
    p.curve_to((21.105, 20.0), (22.0, 19.105), (22.0, 18.0));
    p.line_to((22.0, 8.0));
    p.curve_to((22.0, 6.895), (21.105, 6.0), (20.0, 6.0));
    p.line_to((12.1, 6.0));
    p.curve_to((11.42, 6.007), (10.784, 5.668), (10.41, 5.1));
    p.line_to((9.6, 3.9));
    p.curve_to((9.23, 3.338), (8.603, 3.0), (7.93, 3.0));
    p.line_to((4.0, 3.0));
    p.curve_to((2.895, 3.0), (2.0, 3.895), (2.0, 5.0));
    p.line_to((2.0, 18.0));
    p.curve_to((2.0, 19.105), (2.895, 20.0), (4.0, 20.0));
    p.close_path();
    p
}

pub(super) fn build_keyboard() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((10.0, 8.0));
    p.line_to((10.01, 8.0));
    p.move_to((12.0, 12.0));
    p.line_to((12.01, 12.0));
    p.move_to((14.0, 8.0));
    p.line_to((14.01, 8.0));
    p.move_to((16.0, 12.0));
    p.line_to((16.01, 12.0));
    p.move_to((18.0, 8.0));
    p.line_to((18.01, 8.0));
    p.move_to((6.0, 8.0));
    p.line_to((6.01, 8.0));
    p.move_to((7.0, 16.0));
    p.line_to((17.0, 16.0));
    p.move_to((8.0, 12.0));
    p.line_to((8.01, 12.0));
    extend_shape(&mut p, RoundedRect::new(2.0, 4.0, 22.0, 20.0, 2.0));
    p
}

pub(super) fn build_info() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, Circle::new((12.0, 12.0), 10.0));
    p.move_to((12.0, 16.0));
    p.line_to((12.0, 12.0));
    p.move_to((12.0, 8.0));
    p.line_to((12.01, 8.0));
    p
}

pub(super) fn build_alert_triangle() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((21.73, 18.0));
    p.line_to((13.73, 4.0));
    p.curve_to((13.375, 3.373), (12.71, 2.986), (11.99, 2.986));
    p.curve_to((11.27, 2.986), (10.605, 3.373), (10.25, 4.0));
    p.line_to((2.25, 18.0));
    p.curve_to((1.891, 18.622), (1.893, 19.388), (2.254, 20.008));
    p.curve_to((2.616, 20.628), (3.282, 21.006), (4.0, 21.0));
    p.line_to((20.0, 21.0));
    p.curve_to((20.714, 20.999), (21.374, 20.618), (21.731, 19.999));
    p.curve_to((22.087, 19.38), (22.087, 18.618), (21.73, 18.0));
    p.move_to((12.0, 9.0));
    p.line_to((12.0, 13.0));
    p.move_to((12.0, 17.0));
    p.line_to((12.01, 17.0));
    p
}

pub(super) fn build_terminal() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 19.0));
    p.line_to((20.0, 19.0));
    p.move_to((4.0, 17.0));
    p.line_to((10.0, 11.0));
    p.line_to((4.0, 5.0));
    p
}

pub(super) fn build_crosshair() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, Circle::new((12.0, 12.0), 10.0));
    p.move_to((22.0, 12.0));
    p.line_to((18.0, 12.0));
    p.move_to((6.0, 12.0));
    p.line_to((2.0, 12.0));
    p.move_to((12.0, 6.0));
    p.line_to((12.0, 2.0));
    p.move_to((12.0, 22.0));
    p.line_to((12.0, 18.0));
    p
}

pub(super) fn build_smartphone() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(5.0, 2.0, 19.0, 22.0, 2.0));
    p.move_to((12.0, 18.0));
    p.line_to((12.01, 18.0));
    p
}

pub(super) fn build_pause() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(14.0, 3.0, 19.0, 21.0, 1.0));
    extend_shape(&mut p, RoundedRect::new(5.0, 3.0, 10.0, 21.0, 1.0));
    p
}

pub(super) fn build_square() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(3.0, 3.0, 21.0, 21.0, 2.0));
    p
}

pub(super) fn build_eye() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((2.062, 12.348));
    p.curve_to((1.979, 12.123), (1.979, 11.877), (2.062, 11.652));
    p.curve_to((3.722, 7.627), (7.646, 5.001), (12.0, 5.001));
    p.curve_to((16.354, 5.001), (20.278, 7.627), (21.938, 11.652));
    p.curve_to((22.021, 11.877), (22.021, 12.123), (21.938, 12.348));
    p.curve_to((20.278, 16.373), (16.354, 18.999), (12.0, 18.999));
    p.curve_to((7.646, 18.999), (3.722, 16.373), (2.062, 12.348));
    extend_shape(&mut p, Circle::new((12.0, 12.0), 3.0));
    p
}

pub(super) fn build_trash() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((10.0, 11.0));
    p.line_to((10.0, 17.0));
    p.move_to((14.0, 11.0));
    p.line_to((14.0, 17.0));
    p.move_to((19.0, 6.0));
    p.line_to((19.0, 20.0));
    p.curve_to((19.0, 21.105), (18.105, 22.0), (17.0, 22.0));
    p.line_to((7.0, 22.0));
    p.curve_to((5.895, 22.0), (5.0, 21.105), (5.0, 20.0));
    p.line_to((5.0, 6.0));
    p.move_to((3.0, 6.0));
    p.line_to((21.0, 6.0));
    p.move_to((8.0, 6.0));
    p.line_to((8.0, 4.0));
    p.curve_to((8.0, 2.895), (8.895, 2.0), (10.0, 2.0));
    p.line_to((14.0, 2.0));
    p.curve_to((15.105, 2.0), (16.0, 2.895), (16.0, 4.0));
    p.line_to((16.0, 6.0));
    p
}

pub(super) fn build_external_link() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((15.0, 3.0));
    p.line_to((21.0, 3.0));
    p.line_to((21.0, 9.0));
    p.move_to((10.0, 14.0));
    p.line_to((21.0, 3.0));
    p.move_to((18.0, 13.0));
    p.line_to((18.0, 19.0));
    p.curve_to((18.0, 20.105), (17.105, 21.0), (16.0, 21.0));
    p.line_to((5.0, 21.0));
    p.curve_to((3.895, 21.0), (3.0, 20.105), (3.0, 19.0));
    p.line_to((3.0, 8.0));
    p.curve_to((3.0, 6.895), (3.895, 6.0), (5.0, 6.0));
    p.line_to((11.0, 6.0));
    p
}

pub(super) fn build_app_window() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, RoundedRect::new(2.0, 4.0, 22.0, 20.0, 2.0));
    p.move_to((2.0, 8.0));
    p.line_to((22.0, 8.0));
    p.move_to((6.0, 6.0));
    p.line_to((6.01, 6.0));
    p.move_to((9.5, 6.0));
    p.line_to((9.51, 6.0));
    p
}

pub(super) fn build_zoom_in() -> BezPath {
    let mut p = BezPath::new();
    extend_shape(&mut p, Circle::new((11.0, 11.0), 8.0));
    p.move_to((21.0, 21.0));
    p.line_to((16.65, 16.65));
    p.move_to((11.0, 8.0));
    p.line_to((11.0, 14.0));
    p.move_to((8.0, 11.0));
    p.line_to((14.0, 11.0));
    p
}

pub(super) fn build_wifi_off() -> BezPath {
    let mut p = BezPath::new();
    p.move_to((12.0, 20.0));
    p.line_to((12.01, 20.0));
    p.move_to((8.5, 16.429));
    p.curve_to((10.45, 14.523), (13.55, 14.523), (15.5, 16.429));
    p.move_to((5.0, 12.859));
    p.curve_to((6.45, 11.42), (8.2, 10.52), (10.17, 10.169));
    p.move_to((19.0, 12.859));
    p.curve_to((18.4, 12.26), (17.72, 11.75), (16.993, 11.336));
    p.move_to((2.0, 8.82));
    p.curve_to((3.22, 7.64), (4.63, 6.76), (6.177, 6.177));
    p.move_to((22.0, 8.82));
    p.curve_to((18.96, 5.88), (14.9, 4.58), (10.712, 5.056));
    p.move_to((2.0, 2.0));
    p.line_to((22.0, 22.0));
    p
}
