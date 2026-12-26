//! `DOMPoint`, `DOMPointReadOnly`, `DOMQuad`, `DOMMatrix`, `DOMMatrixReadOnly`,
//! `ClipboardEvent`, `CompositionEvent`, `DragEvent`, and `PerformanceObserver`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_method, define_readonly_prop,
    get_prop, js_bool, js_null, js_num, js_str, js_undef, set_prop,
};
use crate::js::event_ctors::build_event_object;

/// Install geometry, editing/DnD event, and `PerformanceObserver` globals onto `window`.
pub(super) fn install_geometry_and_event_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    install_dom_point(vm, window)?;
    install_dom_quad(vm, window)?;
    install_dom_matrix(vm, window)?;
    install_editing_events(vm, window)?;
    install_performance_observer(vm, window)?;
    Ok(())
}

fn read_num_prop(vm: &mut Vm, obj: Handle, key: &str, default: f64) -> f64 {
    get_prop(vm, obj, key)
        .map(|v| {
            let n = vm.to_number(v);
            if n.is_finite() { n } else { default }
        })
        .unwrap_or(default)
}

fn make_dom_point_obj(vm: &mut Vm, x: f64, y: f64, z: f64, w: f64) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "x", js_num(x))?;
    set_prop(vm, obj, "y", js_num(y))?;
    set_prop(vm, obj, "z", js_num(z))?;
    set_prop(vm, obj, "w", js_num(w))?;
    define_method(
        vm,
        obj,
        "toJSON",
        Box::new(|vm, this, _args| {
            let Some(h) = this.as_handle() else {
                return Ok(js_undef());
            };
            let out = alloc_object(vm)?;
            for (k, d) in [("x", 0.0), ("y", 0.0), ("z", 0.0), ("w", 1.0)] {
                let v = read_num_prop(vm, h, k, d);
                set_prop(vm, out, k, js_num(v))?;
            }
            Ok(JsValue::from_handle(out))
        }),
    )?;
    define_method(
        vm,
        obj,
        "matrixTransform",
        Box::new(|vm, this, args| {
            let Some(ph) = this.as_handle() else {
                return Ok(js_undef());
            };
            let (x, y, z, w) = (
                read_num_prop(vm, ph, "x", 0.0),
                read_num_prop(vm, ph, "y", 0.0),
                read_num_prop(vm, ph, "z", 0.0),
                read_num_prop(vm, ph, "w", 1.0),
            );
            let m = args.first().copied().and_then(|v| v.as_handle());
            let (nx, ny, nz, nw) = if let Some(mh) = m {
                let elems = read_matrix_elems(vm, mh);
                mul_mat_vec(&elems, x, y, z, w)
            } else {
                (x, y, z, w)
            };
            Ok(JsValue::from_handle(make_dom_point_obj(
                vm, nx, ny, nz, nw,
            )?))
        }),
    )?;
    Ok(obj)
}

fn dom_point_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = make_dom_point_obj(
        vm,
        arg_f64(vm, args, 0).unwrap_or(0.0),
        arg_f64(vm, args, 1).unwrap_or(0.0),
        arg_f64(vm, args, 2).unwrap_or(0.0),
        arg_f64(vm, args, 3).unwrap_or(1.0),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn dom_point_from_point(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, z, w) = if let Some(h) = arg(args, 0).as_handle() {
        (
            read_num_prop(vm, h, "x", 0.0),
            read_num_prop(vm, h, "y", 0.0),
            read_num_prop(vm, h, "z", 0.0),
            read_num_prop(vm, h, "w", 1.0),
        )
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    Ok(JsValue::from_handle(make_dom_point_obj(vm, x, y, z, w)?))
}

fn install_dom_point(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for name in ["DOMPoint", "DOMPointReadOnly"] {
        let (ctor, proto) = vm.create_constructor(Box::new(dom_point_ctor))?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        define_method(vm, ctor, "fromPoint", Box::new(dom_point_from_point))?;
        let val = JsValue::from_handle(ctor);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn make_point_from_val(vm: &mut Vm, val: JsValue, dx: f64, dy: f64) -> EcmaResult<Handle> {
    if let Some(h) = val.as_handle() {
        let x = read_num_prop(vm, h, "x", dx);
        let y = read_num_prop(vm, h, "y", dy);
        let z = read_num_prop(vm, h, "z", 0.0);
        let w = read_num_prop(vm, h, "w", 1.0);
        make_dom_point_obj(vm, x, y, z, w)
    } else {
        make_dom_point_obj(vm, dx, dy, 0.0, 1.0)
    }
}

fn make_dom_quad_obj(
    vm: &mut Vm,
    p1: Handle,
    p2: Handle,
    p3: Handle,
    p4: Handle,
) -> EcmaResult<Handle> {
    let q = alloc_object(vm)?;
    for (k, p) in [("p1", p1), ("p2", p2), ("p3", p3), ("p4", p4)] {
        define_readonly_prop(vm, q, k, JsValue::from_handle(p))?;
    }
    define_method(
        vm,
        q,
        "getBounds",
        Box::new(|vm, this, _args| {
            let Some(qh) = this.as_handle() else {
                return Ok(js_undef());
            };
            let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
            for k in ["p1", "p2", "p3", "p4"] {
                if let Ok(pv) = get_prop(vm, qh, k)
                    && let Some(ph) = pv.as_handle()
                {
                    let x = read_num_prop(vm, ph, "x", 0.0);
                    let y = read_num_prop(vm, ph, "y", 0.0);
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
            if !min_x.is_finite() {
                min_x = 0.0;
                max_x = 0.0;
                min_y = 0.0;
                max_y = 0.0;
            }
            let rect = alloc_object(vm)?;
            for (k, v) in [
                ("x", min_x),
                ("y", min_y),
                ("width", max_x - min_x),
                ("height", max_y - min_y),
                ("top", min_y),
                ("right", max_x),
                ("bottom", max_y),
                ("left", min_x),
            ] {
                define_readonly_prop(vm, rect, k, js_num(v))?;
            }
            Ok(JsValue::from_handle(rect))
        }),
    )?;
    define_method(
        vm,
        q,
        "toJSON",
        Box::new(|vm, this, _args| {
            let Some(qh) = this.as_handle() else {
                return Ok(js_undef());
            };
            let out = alloc_object(vm)?;
            for k in ["p1", "p2", "p3", "p4"] {
                let pv = get_prop(vm, qh, k)?;
                set_prop(vm, out, k, pv)?;
            }
            Ok(JsValue::from_handle(out))
        }),
    )?;
    Ok(q)
}

fn dom_quad_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let p1 = make_point_from_val(vm, arg(args, 0), 0.0, 0.0)?;
    let p2 = make_point_from_val(vm, arg(args, 1), 1.0, 0.0)?;
    let p3 = make_point_from_val(vm, arg(args, 2), 1.0, 1.0)?;
    let p4 = make_point_from_val(vm, arg(args, 3), 0.0, 1.0)?;
    Ok(JsValue::from_handle(make_dom_quad_obj(vm, p1, p2, p3, p4)?))
}

fn dom_quad_from_rect(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y, w, h) = if let Some(rh) = arg(args, 0).as_handle() {
        (
            read_num_prop(vm, rh, "x", 0.0),
            read_num_prop(vm, rh, "y", 0.0),
            read_num_prop(vm, rh, "width", 0.0),
            read_num_prop(vm, rh, "height", 0.0),
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let p1 = make_dom_point_obj(vm, x, y, 0.0, 1.0)?;
    let p2 = make_dom_point_obj(vm, x + w, y, 0.0, 1.0)?;
    let p3 = make_dom_point_obj(vm, x + w, y + h, 0.0, 1.0)?;
    let p4 = make_dom_point_obj(vm, x, y + h, 0.0, 1.0)?;
    Ok(JsValue::from_handle(make_dom_quad_obj(vm, p1, p2, p3, p4)?))
}

fn install_dom_quad(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(dom_quad_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "DOMQuad")?;
    define_method(vm, ctor, "fromRect", Box::new(dom_quad_from_rect))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "DOMQuad", val)?;
    vm.set_global("DOMQuad", val);
    Ok(())
}

const IDENTITY_MAT: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, // col 1
    0.0, 1.0, 0.0, 0.0, // col 2
    0.0, 0.0, 1.0, 0.0, // col 3
    0.0, 0.0, 0.0, 1.0, // col 4
];

const MAT_KEYS: [&str; 16] = [
    "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31", "m32", "m33", "m34", "m41",
    "m42", "m43", "m44",
];

fn mul_mat_vec(m: &[f64; 16], x: f64, y: f64, z: f64, w: f64) -> (f64, f64, f64, f64) {
    (
        m[0] * x + m[4] * y + m[8] * z + m[12] * w,
        m[1] * x + m[5] * y + m[9] * z + m[13] * w,
        m[2] * x + m[6] * y + m[10] * z + m[14] * w,
        m[3] * x + m[7] * y + m[11] * z + m[15] * w,
    )
}

fn mul_mat(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0f64; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    out
}

fn read_matrix_elems(vm: &mut Vm, h: Handle) -> [f64; 16] {
    let mut m = IDENTITY_MAT;
    for (i, &k) in MAT_KEYS.iter().enumerate() {
        m[i] = read_num_prop(vm, h, k, IDENTITY_MAT[i]);
    }
    m[0] = read_num_prop(vm, h, "a", m[0]);
    m[1] = read_num_prop(vm, h, "b", m[1]);
    m[4] = read_num_prop(vm, h, "c", m[4]);
    m[5] = read_num_prop(vm, h, "d", m[5]);
    m[12] = read_num_prop(vm, h, "e", m[12]);
    m[13] = read_num_prop(vm, h, "f", m[13]);
    m
}

fn is_2d(m: &[f64; 16]) -> bool {
    m[2] == 0.0
        && m[3] == 0.0
        && m[6] == 0.0
        && m[7] == 0.0
        && m[8] == 0.0
        && m[9] == 0.0
        && m[10] == 1.0
        && m[11] == 0.0
        && m[14] == 0.0
        && m[15] == 1.0
}

fn write_matrix_elems(vm: &mut Vm, h: Handle, m: &[f64; 16]) -> EcmaResult<()> {
    for (i, &k) in MAT_KEYS.iter().enumerate() {
        set_prop(vm, h, k, js_num(m[i]))?;
    }
    for (k, v) in [
        ("a", m[0]),
        ("b", m[1]),
        ("c", m[4]),
        ("d", m[5]),
        ("e", m[12]),
        ("f", m[13]),
    ] {
        set_prop(vm, h, k, js_num(v))?;
    }
    set_prop(vm, h, "is2D", js_bool(is_2d(m)))?;
    set_prop(vm, h, "isIdentity", js_bool(*m == IDENTITY_MAT))?;
    Ok(())
}

fn dom_matrix_multiply(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    let a = read_matrix_elems(vm, h);
    let b = arg(args, 0)
        .as_handle()
        .map_or(IDENTITY_MAT, |bh| read_matrix_elems(vm, bh));
    Ok(JsValue::from_handle(make_dom_matrix_obj(
        vm,
        mul_mat(&a, &b),
    )?))
}

fn dom_matrix_translate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    let a = read_matrix_elems(vm, h);
    let mut t = IDENTITY_MAT;
    t[12] = arg_f64(vm, args, 0).unwrap_or(0.0);
    t[13] = arg_f64(vm, args, 1).unwrap_or(0.0);
    t[14] = arg_f64(vm, args, 2).unwrap_or(0.0);
    Ok(JsValue::from_handle(make_dom_matrix_obj(
        vm,
        mul_mat(&a, &t),
    )?))
}

fn dom_matrix_scale(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    let a = read_matrix_elems(vm, h);
    let sx = arg_f64(vm, args, 0).unwrap_or(1.0);
    let sy = arg_f64(vm, args, 1).unwrap_or(sx);
    let sz = arg_f64(vm, args, 2).unwrap_or(1.0);
    let mut s = IDENTITY_MAT;
    s[0] = sx;
    s[5] = sy;
    s[10] = sz;
    Ok(JsValue::from_handle(make_dom_matrix_obj(
        vm,
        mul_mat(&a, &s),
    )?))
}

fn dom_matrix_transform_point(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    let m = read_matrix_elems(vm, h);
    let (x, y, z, w) = if let Some(ph) = arg(args, 0).as_handle() {
        (
            read_num_prop(vm, ph, "x", 0.0),
            read_num_prop(vm, ph, "y", 0.0),
            read_num_prop(vm, ph, "z", 0.0),
            read_num_prop(vm, ph, "w", 1.0),
        )
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    let (nx, ny, nz, nw) = mul_mat_vec(&m, x, y, z, w);
    Ok(JsValue::from_handle(make_dom_point_obj(
        vm, nx, ny, nz, nw,
    )?))
}

fn dom_matrix_inverse(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    let m = read_matrix_elems(vm, h);
    let det = m[0] * m[5] - m[1] * m[4];
    if !det.is_finite() || det.abs() < 1e-12 {
        return Ok(JsValue::from_handle(make_dom_matrix_obj(
            vm,
            [f64::NAN; 16],
        )?));
    }
    let mut inv = IDENTITY_MAT;
    inv[0] = m[5] / det;
    inv[1] = -m[1] / det;
    inv[4] = -m[4] / det;
    inv[5] = m[0] / det;
    inv[12] = (m[4] * m[13] - m[5] * m[12]) / det;
    inv[13] = (m[1] * m[12] - m[0] * m[13]) / det;
    Ok(JsValue::from_handle(make_dom_matrix_obj(vm, inv)?))
}

fn dom_matrix_to_string(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return js_str(vm, "matrix(1, 0, 0, 1, 0, 0)");
    };
    let m = read_matrix_elems(vm, h);
    if is_2d(&m) {
        js_str(
            vm,
            &format!(
                "matrix({}, {}, {}, {}, {}, {})",
                m[0], m[1], m[4], m[5], m[12], m[13]
            ),
        )
    } else {
        let parts: Vec<String> = m.iter().map(|v| v.to_string()).collect();
        js_str(vm, &format!("matrix3d({})", parts.join(", ")))
    }
}

fn make_dom_matrix_obj(vm: &mut Vm, m: [f64; 16]) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    write_matrix_elems(vm, obj, &m)?;
    define_method(vm, obj, "multiply", Box::new(dom_matrix_multiply))?;
    define_method(vm, obj, "translate", Box::new(dom_matrix_translate))?;
    define_method(vm, obj, "scale", Box::new(dom_matrix_scale))?;
    define_method(
        vm,
        obj,
        "transformPoint",
        Box::new(dom_matrix_transform_point),
    )?;
    define_method(vm, obj, "inverse", Box::new(dom_matrix_inverse))?;
    define_method(vm, obj, "toString", Box::new(dom_matrix_to_string))?;
    Ok(obj)
}

fn parse_css_matrix(raw: &str) -> [f64; 16] {
    let trimmed = raw.trim();
    let Some(start) = trimmed.find('(') else {
        return IDENTITY_MAT;
    };
    let Some(end) = trimmed.rfind(')') else {
        return IDENTITY_MAT;
    };
    let nums: Vec<f64> = trimmed[start + 1..end]
        .split(',')
        .filter_map(|p| p.trim().parse::<f64>().ok())
        .collect();
    let mut m = IDENTITY_MAT;
    if nums.len() == 6 {
        m[0] = nums[0];
        m[1] = nums[1];
        m[4] = nums[2];
        m[5] = nums[3];
        m[12] = nums[4];
        m[13] = nums[5];
    } else if nums.len() == 16 {
        m.copy_from_slice(&nums);
    }
    m
}

fn dom_matrix_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let m = if first.is_undefined() || first.is_null() {
        IDENTITY_MAT
    } else if let Some(h) = first.as_handle()
        && let Some(arr) = vm.heap.array(h)
    {
        let vals: Vec<f64> = arr.iter().map(|v| vm.to_number(*v)).collect();
        let mut out = IDENTITY_MAT;
        if vals.len() == 6 {
            out[0] = vals[0];
            out[1] = vals[1];
            out[4] = vals[2];
            out[5] = vals[3];
            out[12] = vals[4];
            out[13] = vals[5];
        } else if vals.len() == 16 {
            out.copy_from_slice(&vals);
        }
        out
    } else {
        parse_css_matrix(&arg_str(vm, args, 0))
    };
    Ok(JsValue::from_handle(make_dom_matrix_obj(vm, m)?))
}

fn install_dom_matrix(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for name in ["DOMMatrix", "DOMMatrixReadOnly"] {
        let (ctor, proto) = vm.create_constructor(Box::new(dom_matrix_ctor))?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        let val = JsValue::from_handle(ctor);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn event_ctor_with_field(
    vm: &mut Vm,
    args: &[JsValue],
    field: &str,
    default_null: bool,
) -> EcmaResult<JsValue> {
    let ev_type = arg_str(vm, args, 0);
    let init = arg(args, 1);
    let (bubbles, cancelable, field_val) = if let Some(ih) = init.as_handle() {
        let b = get_prop(vm, ih, "bubbles").is_ok_and(|v| vm.is_truthy(v));
        let c = get_prop(vm, ih, "cancelable").is_ok_and(|v| vm.is_truthy(v));
        let fv = get_prop(vm, ih, field).unwrap_or_else(|_| {
            if default_null {
                js_null()
            } else {
                JsValue::undefined()
            }
        });
        (b, c, fv)
    } else {
        (
            false,
            false,
            if default_null {
                js_null()
            } else {
                JsValue::undefined()
            },
        )
    };
    let ev = build_event_object(vm, &ev_type, bubbles, cancelable, None, js_null())?;
    let val = if field_val.is_undefined() && !default_null {
        js_str(vm, "")?
    } else if field_val.is_undefined() {
        js_null()
    } else {
        field_val
    };
    set_prop(vm, ev, field, val)?;
    Ok(JsValue::from_handle(ev))
}

type EventCtorFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

fn install_editing_events(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let specs: [(&str, EventCtorFn); 2] = [
        ("ClipboardEvent", |vm, _, a| {
            event_ctor_with_field(vm, a, "clipboardData", true)
        }),
        ("CompositionEvent", |vm, _, a| {
            event_ctor_with_field(vm, a, "data", false)
        }),
    ];
    for (name, ctor_fn) in specs {
        let (ctor, proto) = vm.create_constructor(Box::new(ctor_fn))?;
        crate::js::ecmar_rt::define_ctor_meta(vm, ctor, name, 1)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        let val = JsValue::from_handle(ctor);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

fn perf_observer_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_method(
        vm,
        obj,
        "observe",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    define_method(
        vm,
        obj,
        "disconnect",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    define_method(
        vm,
        obj,
        "takeRecords",
        Box::new(|vm, _this, _args| Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?))),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn install_performance_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(perf_observer_ctor))?;
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "PerformanceObserver", 1)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "PerformanceObserver")?;
    let mut types = Vec::with_capacity(6);
    for t in [
        "mark",
        "measure",
        "navigation",
        "resource",
        "paint",
        "longtask",
    ] {
        types.push(js_str(vm, t)?);
    }
    let arr = alloc_array(vm, types)?;
    define_readonly_prop(vm, ctor, "supportedEntryTypes", JsValue::from_handle(arr))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "PerformanceObserver", val)?;
    vm.set_global("PerformanceObserver", val);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(script: &str) -> Vec<String> {
        let dom = parse_html_chunked("<html><body></body></html>");
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        state.borrow().console_logs.clone()
    }

    #[test]
    fn geometry_events_and_perf_observer() {
        let logs = run(r#"
            const m = new DOMMatrix().translate(10, 20).scale(2, 3);
            const pt = m.transformPoint(new DOMPoint(1, 2));
            console.log("pt:" + pt.x + "," + pt.y);
            const inv = m.inverse().transformPoint(pt);
            console.log("inv:" + Math.round(inv.x) + "," + Math.round(inv.y));
            const q = DOMQuad.fromRect({ x: 5, y: 6, width: 10, height: 20 });
            const b = q.getBounds();
            console.log("quad:" + b.left + "," + b.top + "," + b.width + "," + b.height);
            const ce = new ClipboardEvent("copy", { bubbles: true, cancelable: true });
            const comp = new CompositionEvent("compositionupdate", { data: "abc" });
            const drag = new DragEvent("drop", { bubbles: true });
            console.log("evs:" + ce.type + ":" + ce.bubbles + ":" + comp.data + ":" + drag.dataTransfer);
            const po = new PerformanceObserver(() => {});
            console.log("po:" + PerformanceObserver.supportedEntryTypes.includes("mark") + ":" + po.takeRecords().length);
            "#);
        assert_eq!(
            logs,
            vec![
                "pt:12,26",
                "inv:1,2",
                "quad:5,6,10,20",
                "evs:copy:true:abc:null",
                "po:true:0",
            ]
        );
    }
}
