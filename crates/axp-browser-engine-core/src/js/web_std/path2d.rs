//! Standard `Path2D` Web API binding and SVG path data parser for `ecmar`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::Canvas2D;
use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, arg_bool, arg_f64, define_stateless_method, get_prop, get_this_data,
    get_this_data_mut, get_vm_data, install_host_data_object, js_undef, pin_internal_gc_root,
    set_vm_data, type_error,
};

use super::helpers::register_ctor;

const MAX_PATH2D_COMMANDS: usize = 16_384;

struct Path2DProtoRoot(Handle);

/// Recorded geometry command stored on a `Path2D` instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum PathCommand {
    MoveTo(f64, f64),
    LineTo(f64, f64),
    ClosePath,
    BezierCurveTo {
        cp1x: f64,
        cp1y: f64,
        cp2x: f64,
        cp2y: f64,
        x: f64,
        y: f64,
    },
    QuadraticCurveTo {
        cpx: f64,
        cpy: f64,
        x: f64,
        y: f64,
    },
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    Arc {
        x: f64,
        y: f64,
        r: f64,
        start: f64,
        end: f64,
        ccw: bool,
    },
    ArcTo {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        r: f64,
    },
    Ellipse {
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rot: f64,
        start: f64,
        end: f64,
        ccw: bool,
    },
    RoundRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: [f64; 4],
    },
}

#[derive(Debug, Clone, Default)]
struct Path2DData {
    commands: Vec<PathCommand>,
}

impl Path2DData {
    fn push(&mut self, cmd: PathCommand) {
        if self.commands.len() < MAX_PATH2D_COMMANDS {
            self.commands.push(cmd);
        }
    }
}

impl HostData for Path2DData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install the `Path2D` constructor and prototype on `window` and global scope.
pub(super) fn install_path2d_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (_ctor, proto) = register_ctor(vm, window, "Path2D", Box::new(path2d_ctor))?;
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, Path2DProtoRoot(proto));
    let methods: &[(&str, StatelessMethodFn)] = &[
        ("addPath", p2d_add_path),
        ("closePath", p2d_close_path),
        ("moveTo", p2d_move_to),
        ("lineTo", p2d_line_to),
        ("bezierCurveTo", p2d_bezier_curve_to),
        ("quadraticCurveTo", p2d_quadratic_curve_to),
        ("arc", p2d_arc),
        ("arcTo", p2d_arc_to),
        ("ellipse", p2d_ellipse),
        ("rect", p2d_rect),
        ("roundRect", p2d_round_rect),
    ];
    for &(name, f) in methods {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

/// Return cloned commands if `val` is a `Path2D` instance.
pub(super) fn extract_path2d_commands(vm: &Vm, val: JsValue) -> Option<Vec<PathCommand>> {
    let handle = val.as_handle()?;
    let data = vm.host_data::<Path2DData>(handle)?;
    Some(data.commands.clone())
}

/// Replay `commands` onto `canvas`'s current path.
pub(super) fn replay_commands_on_canvas(canvas: &mut Canvas2D, commands: &[PathCommand]) {
    canvas.begin_path();
    for cmd in commands {
        match *cmd {
            PathCommand::MoveTo(x, y) => canvas.move_to(x, y),
            PathCommand::LineTo(x, y) => canvas.line_to(x, y),
            PathCommand::ClosePath => canvas.close_path(),
            PathCommand::BezierCurveTo { x, y, .. }
            | PathCommand::QuadraticCurveTo { x, y, .. } => canvas.line_to(x, y),
            PathCommand::ArcTo { x2, y2, .. } => canvas.line_to(x2, y2),
            PathCommand::Rect { x, y, w, h } => push_rect_on_canvas(canvas, x, y, w, h),
            PathCommand::RoundRect { x, y, w, h, .. } => push_rect_on_canvas(canvas, x, y, w, h),
            PathCommand::Arc {
                x,
                y,
                r,
                start,
                end,
                ccw,
            } => canvas.arc(x, y, r, start, end, ccw),
            PathCommand::Ellipse {
                x,
                y,
                rx,
                ry,
                start,
                end,
                ccw,
                ..
            } => {
                let r = if rx.is_finite() && ry.is_finite() {
                    rx.max(ry)
                } else {
                    rx
                };
                canvas.arc(x, y, r, start, end, ccw);
            }
        }
    }
}

pub(super) fn push_rect_on_canvas(canvas: &mut Canvas2D, x: f64, y: f64, w: f64, h: f64) {
    canvas.move_to(x, y);
    canvas.line_to(x + w, y);
    canvas.line_to(x + w, y + h);
    canvas.line_to(x, y + h);
    canvas.close_path();
}

fn path2d_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<Path2DProtoRoot>(vm)
        .map(|r| r.0)
        .ok_or_else(|| type_error("Path2D prototype not initialized"))?;
    let commands = if let Some(first) = args.first().copied() {
        if first.is_undefined() {
            Vec::new()
        } else if let Some(existing) = extract_path2d_commands(vm, first) {
            existing
        } else {
            parse_svg_path(&vm.format_value(first))
        }
    } else {
        Vec::new()
    };
    let obj = install_host_data_object(vm, Some(proto), Path2DData { commands })?;
    Ok(JsValue::from_handle(obj))
}

fn p2d_mut(vm: &mut Vm, this: JsValue) -> EcmaResult<&mut Path2DData> {
    get_this_data_mut(vm, this).ok_or_else(|| type_error("invalid Path2D receiver"))
}

fn p2d_add_path(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if get_this_data::<Path2DData>(vm, this).is_none() {
        return Err(type_error("invalid Path2D receiver"));
    }
    let Some(other) = extract_path2d_commands(vm, arg(args, 0)) else {
        return Ok(js_undef());
    };
    let data = p2d_mut(vm, this)?;
    let remaining = MAX_PATH2D_COMMANDS.saturating_sub(data.commands.len());
    data.commands.extend(other.into_iter().take(remaining));
    Ok(js_undef())
}

fn p2d_close_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    p2d_mut(vm, this)?.push(PathCommand::ClosePath);
    Ok(js_undef())
}

fn p2d_move_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    if x.is_finite() && y.is_finite() {
        p2d_mut(vm, this)?.push(PathCommand::MoveTo(x, y));
    }
    Ok(js_undef())
}

fn p2d_line_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    if x.is_finite() && y.is_finite() {
        p2d_mut(vm, this)?.push(PathCommand::LineTo(x, y));
    }
    Ok(js_undef())
}

fn p2d_bezier_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3, 4, 5].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    if vals.iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::BezierCurveTo {
            cp1x: vals[0],
            cp1y: vals[1],
            cp2x: vals[2],
            cp2y: vals[3],
            x: vals[4],
            y: vals[5],
        });
    }
    Ok(js_undef())
}

fn p2d_quadratic_curve_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    if vals.iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::QuadraticCurveTo {
            cpx: vals[0],
            cpy: vals[1],
            x: vals[2],
            y: vals[3],
        });
    }
    Ok(js_undef())
}

fn p2d_arc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let y = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    let r = arg_f64(vm, args, 2).unwrap_or(f64::NAN);
    let start = arg_f64(vm, args, 3).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 4).unwrap_or(f64::NAN);
    let ccw = arg_bool(vm, args, 5);
    if [x, y, r, start, end].iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::Arc {
            x,
            y,
            r,
            start,
            end,
            ccw,
        });
    }
    Ok(js_undef())
}

fn p2d_arc_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3, 4].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    if vals.iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::ArcTo {
            x1: vals[0],
            y1: vals[1],
            x2: vals[2],
            y2: vals[3],
            r: vals[4],
        });
    }
    Ok(js_undef())
}

fn p2d_ellipse(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3, 4, 5, 6].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    let ccw = arg_bool(vm, args, 7);
    if vals.iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::Ellipse {
            x: vals[0],
            y: vals[1],
            rx: vals[2],
            ry: vals[3],
            rot: vals[4],
            start: vals[5],
            end: vals[6],
            ccw,
        });
    }
    Ok(js_undef())
}

fn p2d_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    if vals.iter().all(|v| v.is_finite()) {
        p2d_mut(vm, this)?.push(PathCommand::Rect {
            x: vals[0],
            y: vals[1],
            w: vals[2],
            h: vals[3],
        });
    }
    Ok(js_undef())
}

fn read_corner_radii(vm: &mut Vm, val: JsValue) -> EcmaResult<[f64; 4]> {
    if val.is_nullish() {
        return Ok([0.0; 4]);
    }
    if let Some(arr) = val.as_handle() {
        let len_val = get_prop(vm, arr, "length")?;
        let len = (vm.to_number(len_val).max(0.0) as usize).min(4);
        let mut raw = [0.0; 4];
        for (i, slot) in raw.iter_mut().enumerate().take(len) {
            let v = get_prop(vm, arr, &i.to_string())?;
            let n = vm.to_number(v);
            *slot = if n.is_finite() { n.max(0.0) } else { 0.0 };
        }
        return Ok(match len {
            0 => [0.0; 4],
            1 => [raw[0]; 4],
            2 => [raw[0], raw[1], raw[0], raw[1]],
            3 => [raw[0], raw[1], raw[2], raw[1]],
            _ => raw,
        });
    }
    let n = vm.to_number(val);
    let r = if n.is_finite() { n.max(0.0) } else { 0.0 };
    Ok([r; 4])
}

fn p2d_round_rect(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = [0, 1, 2, 3].map(|i| arg_f64(vm, args, i).unwrap_or(f64::NAN));
    if vals.iter().all(|v| v.is_finite()) {
        let radii = read_corner_radii(vm, arg(args, 4))?;
        p2d_mut(vm, this)?.push(PathCommand::RoundRect {
            x: vals[0],
            y: vals[1],
            w: vals[2],
            h: vals[3],
            radii,
        });
    }
    Ok(js_undef())
}

struct SvgCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn read_number(&mut self) -> Option<f64> {
        self.skip_sep();
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut saw_digit = false;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            saw_digit = true;
            self.pos += 1;
        }
        if matches!(self.peek(), Some(b'.')) {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                saw_digit = true;
                self.pos += 1;
            }
        }
        if !saw_digit {
            self.pos = start;
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        let s = std::str::from_utf8(self.bytes.get(start..self.pos)?).ok()?;
        let val = s.parse::<f64>().ok()?;
        if val.is_finite() { Some(val) } else { None }
    }
}

fn parse_svg_path(input: &str) -> Vec<PathCommand> {
    let mut cur = SvgCursor::new(input);
    let mut out = Vec::new();
    let mut cmd = 0u8;
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);

    while out.len() < MAX_PATH2D_COMMANDS {
        cur.skip_sep();
        let Some(b) = cur.peek() else {
            break;
        };
        if b.is_ascii_alphabetic() {
            cmd = b;
            cur.pos += 1;
            if matches!(cmd, b'Z' | b'z') {
                out.push(PathCommand::ClosePath);
                cx = sx;
                cy = sy;
                cmd = 0;
            }
            continue;
        }
        let Some(next_cmd) =
            step_svg_command(&mut cur, cmd, &mut cx, &mut cy, &mut sx, &mut sy, &mut out)
        else {
            cur.pos += 1;
            continue;
        };
        cmd = next_cmd;
    }
    out
}

fn step_svg_command(
    cur: &mut SvgCursor<'_>,
    cmd: u8,
    cx: &mut f64,
    cy: &mut f64,
    sx: &mut f64,
    sy: &mut f64,
    out: &mut Vec<PathCommand>,
) -> Option<u8> {
    match cmd {
        b'M' | b'm' => {
            let (x, y) = (cur.read_number()?, cur.read_number()?);
            let (nx, ny) = if cmd == b'm' {
                (*cx + x, *cy + y)
            } else {
                (x, y)
            };
            out.push(PathCommand::MoveTo(nx, ny));
            (*cx, *cy, *sx, *sy) = (nx, ny, nx, ny);
            Some(if cmd == b'm' { b'l' } else { b'L' })
        }
        b'L' | b'l' => {
            let (x, y) = (cur.read_number()?, cur.read_number()?);
            let (nx, ny) = if cmd == b'l' {
                (*cx + x, *cy + y)
            } else {
                (x, y)
            };
            out.push(PathCommand::LineTo(nx, ny));
            (*cx, *cy) = (nx, ny);
            Some(cmd)
        }
        b'H' | b'h' => {
            let x = cur.read_number()?;
            let nx = if cmd == b'h' { *cx + x } else { x };
            out.push(PathCommand::LineTo(nx, *cy));
            *cx = nx;
            Some(cmd)
        }
        b'V' | b'v' => {
            let y = cur.read_number()?;
            let ny = if cmd == b'v' { *cy + y } else { y };
            out.push(PathCommand::LineTo(*cx, ny));
            *cy = ny;
            Some(cmd)
        }
        b'C' | b'c' => {
            let (x1, y1) = (cur.read_number()?, cur.read_number()?);
            let (x2, y2) = (cur.read_number()?, cur.read_number()?);
            let (x, y) = (cur.read_number()?, cur.read_number()?);
            let (ox, oy) = if cmd == b'c' { (*cx, *cy) } else { (0.0, 0.0) };
            let (nx, ny) = (ox + x, oy + y);
            out.push(PathCommand::BezierCurveTo {
                cp1x: ox + x1,
                cp1y: oy + y1,
                cp2x: ox + x2,
                cp2y: oy + y2,
                x: nx,
                y: ny,
            });
            (*cx, *cy) = (nx, ny);
            Some(cmd)
        }
        b'Q' | b'q' => {
            let (x1, y1) = (cur.read_number()?, cur.read_number()?);
            let (x, y) = (cur.read_number()?, cur.read_number()?);
            let (ox, oy) = if cmd == b'q' { (*cx, *cy) } else { (0.0, 0.0) };
            let (nx, ny) = (ox + x, oy + y);
            out.push(PathCommand::QuadraticCurveTo {
                cpx: ox + x1,
                cpy: oy + y1,
                x: nx,
                y: ny,
            });
            (*cx, *cy) = (nx, ny);
            Some(cmd)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::FetchCacheMap;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| dom.text_content(s.slot_index))
            .unwrap_or_default()
    }

    fn run_script(dom: &mut SlabDom, script: &str) {
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let res = realm.eval_script(dom, script, JsLimits::default(), None, None, &cache);
        assert!(res.is_ok(), "eval script error: {res:?}");
    }

    #[test]
    fn parse_svg_path_commands_and_ignore_unknown() {
        let cmds = parse_svg_path("M 0 0 L 10 10 h 5 v -2 C 1 2 3 4 5 6 Q 7 8 9 10 Z @bad");
        assert_eq!(cmds.len(), 7);
        assert_eq!(cmds[0], PathCommand::MoveTo(0.0, 0.0));
        assert_eq!(cmds[1], PathCommand::LineTo(10.0, 10.0));
        assert_eq!(cmds[2], PathCommand::LineTo(15.0, 10.0));
        assert_eq!(cmds[3], PathCommand::LineTo(15.0, 8.0));
        assert!(matches!(cmds[4], PathCommand::BezierCurveTo { .. }));
        assert!(matches!(cmds[5], PathCommand::QuadraticCurveTo { .. }));
        assert_eq!(cmds[6], PathCommand::ClosePath);
    }

    #[test]
    fn path2d_js_api_and_canvas_integration() {
        let mut dom = parse_html_chunked(
            r#"<html><body><canvas id="c" width="64" height="64"></canvas><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const p0 = new Path2D();
            p0.moveTo(0, 0);
            p0.lineTo(10, 0);
            p0.roundRect(2, 2, 20, 20, [4, 2]);
            p0.bezierCurveTo(1, 2, 3, 4, 5, 6);
            p0.quadraticCurveTo(2, 3, 4, 5);
            p0.arc(10, 10, 5, 0, Math.PI, false);
            p0.arcTo(10, 10, 20, 20, 4);
            p0.ellipse(10, 10, 6, 4, 0, 0, Math.PI * 2, false);
            p0.rect(0, 0, 5, 5);
            p0.closePath();

            const p1 = new Path2D(p0);
            const p2 = new Path2D("M0 0 L10 10 Z");
            p1.addPath(p2);

            const ctx = document.getElementById('c').getContext('2d');
            ctx.fill(p1);
            ctx.stroke(p2);
            ctx.clip(p2);
            ctx.roundRect(1, 1, 10, 10, 2);

            document.getElementById('res').textContent = [
                p0 instanceof Path2D,
                p1 instanceof Path2D,
                p2 instanceof Path2D,
                typeof Path2D.prototype.roundRect === 'function',
            ].join(',');
            "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true");
    }

    #[test]
    fn zero_sized_canvas2d_js_operations_do_not_throw() {
        let mut dom = parse_html_chunked(
            r#"<html><body><canvas id="c1" width="1280" height="0"></canvas><canvas id="c2" width="0" height="100"></canvas><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            function exercise(id) {
                const ctx = document.getElementById(id).getContext('2d');
                if (!ctx) return 'null';
                ctx.save();
                ctx.scale(2, 2);
                ctx.clearRect(0, 0, 10, 10);
                ctx.fillRect(0, 0, 10, 10);
                ctx.strokeRect(0, 0, 10, 10);
                ctx.fillText('hi', 1, 1);
                ctx.restore();
                return 'ok';
            }
            document.getElementById('res').textContent = exercise('c1') + ',' + exercise('c2');
            "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "ok,ok");
    }
}
