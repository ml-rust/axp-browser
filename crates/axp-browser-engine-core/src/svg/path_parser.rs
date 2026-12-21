//! Complete SVG 2 path `d` attribute parser with elliptical arc-to-cubic conversion.

use std::f32::consts::PI;

use axp_browser_proto::SvgPathSegment;

/// Maximum number of path segments emitted by [`parse_svg_path`].
const MAX_PATH_SEGMENTS: usize = 65_536;

/// Parse an SVG 2 path `d` attribute into absolute [`SvgPathSegment`] commands.
///
/// Supports `M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, and `Z/z`.
/// Elliptical arcs (`A/a`) are converted into 1..=4 cubic Bézier segments.
#[must_use]
pub fn parse_svg_path(d: &str) -> Vec<SvgPathSegment> {
    let mut parser = PathParser {
        bytes: d.as_bytes(),
        pos: 0,
        cur_x: 0.0,
        cur_y: 0.0,
        sub_x: 0.0,
        sub_y: 0.0,
        last_cmd: None,
        last_ctrl_x: 0.0,
        last_ctrl_y: 0.0,
        segments: Vec::new(),
    };
    parser.parse_all();
    parser.segments
}

struct PathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    cur_x: f32,
    cur_y: f32,
    sub_x: f32,
    sub_y: f32,
    last_cmd: Option<u8>,
    last_ctrl_x: f32,
    last_ctrl_y: f32,
    segments: Vec<SvgPathSegment>,
}

impl PathParser<'_> {
    fn parse_all(&mut self) {
        let mut active_cmd: Option<u8> = None;
        loop {
            if self.segments.len() >= MAX_PATH_SEGMENTS {
                break;
            }
            self.skip_ws_comma();
            if self.pos >= self.bytes.len() {
                break;
            }
            let ch = self.bytes[self.pos];
            let cmd = if ch.is_ascii_alphabetic() {
                self.pos += 1;
                active_cmd = Some(ch);
                ch
            } else if let Some(prev) = active_cmd {
                match prev {
                    b'M' => b'L',
                    b'm' => b'l',
                    other => other,
                }
            } else {
                break;
            };
            if !self.dispatch(cmd, &mut active_cmd) {
                break;
            }
        }
    }

    fn dispatch(&mut self, cmd: u8, active_cmd: &mut Option<u8>) -> bool {
        let ok = match cmd {
            b'M' | b'm' => self.parse_move(cmd == b'm', active_cmd),
            b'L' | b'l' => self.parse_line(cmd == b'l'),
            b'H' | b'h' => self.parse_horiz(cmd == b'h'),
            b'V' | b'v' => self.parse_vert(cmd == b'v'),
            b'C' | b'c' => self.parse_cubic(cmd == b'c'),
            b'S' | b's' => self.parse_smooth_cubic(cmd == b's'),
            b'Q' | b'q' => self.parse_quad(cmd == b'q'),
            b'T' | b't' => self.parse_smooth_quad(cmd == b't'),
            b'A' | b'a' => self.parse_arc(cmd == b'a'),
            b'Z' | b'z' => {
                self.segments.push(SvgPathSegment::Close);
                self.cur_x = self.sub_x;
                self.cur_y = self.sub_y;
                *active_cmd = None;
                true
            }
            _ => false,
        };
        if ok {
            self.last_cmd = Some(cmd);
        }
        ok
    }

    fn parse_move(&mut self, rel: bool, active_cmd: &mut Option<u8>) -> bool {
        let (Some(x), Some(y)) = (self.next_number(), self.next_number()) else {
            return false;
        };
        let (nx, ny) = if rel {
            (self.cur_x + x, self.cur_y + y)
        } else {
            (x, y)
        };
        self.segments.push(SvgPathSegment::MoveTo { x: nx, y: ny });
        self.cur_x = nx;
        self.cur_y = ny;
        self.sub_x = nx;
        self.sub_y = ny;
        *active_cmd = Some(if rel { b'l' } else { b'L' });
        true
    }

    fn parse_line(&mut self, rel: bool) -> bool {
        let (Some(x), Some(y)) = (self.next_number(), self.next_number()) else {
            return false;
        };
        let (nx, ny) = if rel {
            (self.cur_x + x, self.cur_y + y)
        } else {
            (x, y)
        };
        self.segments.push(SvgPathSegment::LineTo { x: nx, y: ny });
        self.cur_x = nx;
        self.cur_y = ny;
        true
    }

    fn parse_horiz(&mut self, rel: bool) -> bool {
        let Some(x) = self.next_number() else {
            return false;
        };
        let nx = if rel { self.cur_x + x } else { x };
        self.segments.push(SvgPathSegment::LineTo {
            x: nx,
            y: self.cur_y,
        });
        self.cur_x = nx;
        true
    }

    fn parse_vert(&mut self, rel: bool) -> bool {
        let Some(y) = self.next_number() else {
            return false;
        };
        let ny = if rel { self.cur_y + y } else { y };
        self.segments.push(SvgPathSegment::LineTo {
            x: self.cur_x,
            y: ny,
        });
        self.cur_y = ny;
        true
    }

    fn parse_cubic(&mut self, rel: bool) -> bool {
        let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_number(),
        ) else {
            return false;
        };
        let (ox, oy) = if rel {
            (self.cur_x, self.cur_y)
        } else {
            (0.0, 0.0)
        };
        let (cx1, cy1, cx2, cy2, ex, ey) = (ox + x1, oy + y1, ox + x2, oy + y2, ox + x, oy + y);
        self.segments.push(SvgPathSegment::CubicTo {
            x1: cx1,
            y1: cy1,
            x2: cx2,
            y2: cy2,
            x: ex,
            y: ey,
        });
        self.last_ctrl_x = cx2;
        self.last_ctrl_y = cy2;
        self.cur_x = ex;
        self.cur_y = ey;
        true
    }

    fn parse_smooth_cubic(&mut self, rel: bool) -> bool {
        let (Some(x2), Some(y2), Some(x), Some(y)) = (
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_number(),
        ) else {
            return false;
        };
        let (ox, oy) = if rel {
            (self.cur_x, self.cur_y)
        } else {
            (0.0, 0.0)
        };
        let (cx1, cy1) = if matches!(self.last_cmd, Some(b'C' | b'c' | b'S' | b's')) {
            (
                2.0 * self.cur_x - self.last_ctrl_x,
                2.0 * self.cur_y - self.last_ctrl_y,
            )
        } else {
            (self.cur_x, self.cur_y)
        };
        let (cx2, cy2, ex, ey) = (ox + x2, oy + y2, ox + x, oy + y);
        self.segments.push(SvgPathSegment::CubicTo {
            x1: cx1,
            y1: cy1,
            x2: cx2,
            y2: cy2,
            x: ex,
            y: ey,
        });
        self.last_ctrl_x = cx2;
        self.last_ctrl_y = cy2;
        self.cur_x = ex;
        self.cur_y = ey;
        true
    }

    fn parse_quad(&mut self, rel: bool) -> bool {
        let (Some(x1), Some(y1), Some(x), Some(y)) = (
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_number(),
        ) else {
            return false;
        };
        let (ox, oy) = if rel {
            (self.cur_x, self.cur_y)
        } else {
            (0.0, 0.0)
        };
        let (cx1, cy1, ex, ey) = (ox + x1, oy + y1, ox + x, oy + y);
        self.segments.push(SvgPathSegment::QuadTo {
            x1: cx1,
            y1: cy1,
            x: ex,
            y: ey,
        });
        self.last_ctrl_x = cx1;
        self.last_ctrl_y = cy1;
        self.cur_x = ex;
        self.cur_y = ey;
        true
    }

    fn parse_smooth_quad(&mut self, rel: bool) -> bool {
        let (Some(x), Some(y)) = (self.next_number(), self.next_number()) else {
            return false;
        };
        let (ox, oy) = if rel {
            (self.cur_x, self.cur_y)
        } else {
            (0.0, 0.0)
        };
        let (cx1, cy1) = if matches!(self.last_cmd, Some(b'Q' | b'q' | b'T' | b't')) {
            (
                2.0 * self.cur_x - self.last_ctrl_x,
                2.0 * self.cur_y - self.last_ctrl_y,
            )
        } else {
            (self.cur_x, self.cur_y)
        };
        let (ex, ey) = (ox + x, oy + y);
        self.segments.push(SvgPathSegment::QuadTo {
            x1: cx1,
            y1: cy1,
            x: ex,
            y: ey,
        });
        self.last_ctrl_x = cx1;
        self.last_ctrl_y = cy1;
        self.cur_x = ex;
        self.cur_y = ey;
        true
    }

    fn parse_arc(&mut self, rel: bool) -> bool {
        let (Some(rx), Some(ry), Some(x_rot), Some(large_arc), Some(sweep), Some(x), Some(y)) = (
            self.next_number(),
            self.next_number(),
            self.next_number(),
            self.next_flag(),
            self.next_flag(),
            self.next_number(),
            self.next_number(),
        ) else {
            return false;
        };
        let (ex, ey) = if rel {
            (self.cur_x + x, self.cur_y + y)
        } else {
            (x, y)
        };
        arc_to_cubics(
            self.cur_x,
            self.cur_y,
            rx,
            ry,
            x_rot,
            large_arc,
            sweep,
            ex,
            ey,
            &mut self.segments,
        );
        self.cur_x = ex;
        self.cur_y = ey;
        true
    }

    fn skip_ws_comma(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_ws_comma();
        let b = *self.bytes.get(self.pos)?;
        match b {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn next_number(&mut self) -> Option<f32> {
        self.skip_ws_comma();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut has_digits = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
            has_digits = true;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                has_digits = true;
            }
        }
        if !has_digits {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                exp_digits = true;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        let slice = std::str::from_utf8(self.bytes.get(start..self.pos)?).ok()?;
        let val = slice.parse::<f32>().ok()?;
        val.is_finite().then_some(val)
    }
}

/// Convert an SVG elliptical arc to 1..=4 cubic Bézier segments per W3C SVG 2 Appendix B.2.
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    x1: f32,
    y1: f32,
    raw_rx: f32,
    raw_ry: f32,
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
    out: &mut Vec<SvgPathSegment>,
) {
    if !x1.is_finite()
        || !y1.is_finite()
        || !raw_rx.is_finite()
        || !raw_ry.is_finite()
        || !x_rot_deg.is_finite()
        || !x2.is_finite()
        || !y2.is_finite()
    {
        return;
    }
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    let mut rx = raw_rx.abs();
    let mut ry = raw_ry.abs();
    if rx < 1e-6 || ry < 1e-6 {
        if out.len() < MAX_PATH_SEGMENTS {
            out.push(SvgPathSegment::LineTo { x: x2, y: y2 });
        }
        return;
    }

    let phi = x_rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if !lambda.is_finite() {
        return;
    }
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-9);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    if !cx.is_finite()
        || !cy.is_finite()
        || !ux.is_finite()
        || !uy.is_finite()
        || !vx.is_finite()
        || !vy.is_finite()
    {
        return;
    }

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }

    let n_segs = ((dtheta.abs() / (PI * 0.5)).ceil() as usize).clamp(1, 8);
    let seg_angle = dtheta / (n_segs as f32);
    let alpha = (4.0 / 3.0) * (seg_angle * 0.25).tan();
    if !theta1.is_finite() || !dtheta.is_finite() || !alpha.is_finite() {
        return;
    }

    emit_arc_cubics(
        ArcParams {
            cx,
            cy,
            rx,
            ry,
            sin_phi,
            cos_phi,
            theta1,
            seg_angle,
            alpha,
            n_segs,
            end_x: x2,
            end_y: y2,
        },
        out,
    );
}

struct ArcParams {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    sin_phi: f32,
    cos_phi: f32,
    theta1: f32,
    seg_angle: f32,
    alpha: f32,
    n_segs: usize,
    end_x: f32,
    end_y: f32,
}

fn emit_arc_cubics(p: ArcParams, out: &mut Vec<SvgPathSegment>) {
    let map = |px: f32, py: f32| -> (f32, f32) {
        let ex = px * p.rx;
        let ey = py * p.ry;
        (
            p.cos_phi * ex - p.sin_phi * ey + p.cx,
            p.sin_phi * ex + p.cos_phi * ey + p.cy,
        )
    };
    for i in 0..p.n_segs {
        if out.len() >= MAX_PATH_SEGMENTS {
            break;
        }
        let t0 = p.theta1 + p.seg_angle * (i as f32);
        let t1 = t0 + p.seg_angle;
        let (s0, c0) = t0.sin_cos();
        let (s1, c1) = t1.sin_cos();
        let (cx1, cy1) = map(c0 - p.alpha * s0, s0 + p.alpha * c0);
        let (cx2, cy2) = map(c1 + p.alpha * s1, s1 - p.alpha * c1);
        let (ex, ey) = if i + 1 == p.n_segs {
            (p.end_x, p.end_y)
        } else {
            map(c1, s1)
        };
        if !cx1.is_finite()
            || !cy1.is_finite()
            || !cx2.is_finite()
            || !cy2.is_finite()
            || !ex.is_finite()
            || !ey.is_finite()
        {
            return;
        }
        out.push(SvgPathSegment::CubicTo {
            x1: cx1,
            y1: cy1,
            x2: cx2,
            y2: cy2,
            x: ex,
            y: ey,
        });
    }
}

fn vec_angle(ux: f32, uy: f32, vx: f32, vy: f32) -> f32 {
    let dot = ux * vx + uy * vy;
    let det = ux * vy - uy * vx;
    det.atan2(dot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_svg2_path_commands_including_arcs() {
        let segs = parse_svg_path(
            "M 0 0 L 10 0 h 5 v 10 C 15 15 10 20 5 20 S 0 15 0 10 Q 2 5 5 5 T 10 5 A 10 10 0 0120 15 Z",
        );
        assert!(matches!(segs.first(), Some(SvgPathSegment::MoveTo { .. })));
        assert!(matches!(segs.last(), Some(SvgPathSegment::Close)));
        let cubic_count = segs
            .iter()
            .filter(|s| matches!(s, SvgPathSegment::CubicTo { .. }))
            .count();
        assert!(
            cubic_count >= 3,
            "expected C + S + arc cubics, got {cubic_count}"
        );
        let quad_count = segs
            .iter()
            .filter(|s| matches!(s, SvgPathSegment::QuadTo { .. }))
            .count();
        assert_eq!(quad_count, 2);
    }

    #[test]
    fn arc_endpoint_matches_target() {
        let segs = parse_svg_path("M 0 0 A 50 25 0 0 1 100 0");
        assert!(segs.len() >= 2);
        if let Some(SvgPathSegment::CubicTo { x, y, .. }) = segs.last() {
            assert!((*x - 100.0).abs() < 1e-3);
            assert!(y.abs() < 1e-3);
        } else {
            panic!("expected cubic segment");
        }
    }
}
