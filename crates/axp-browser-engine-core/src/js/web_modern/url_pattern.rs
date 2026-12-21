use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, get_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_str, js_undef, set_prop, type_error,
};
use crate::url_pattern::{UrlPattern, UrlPatternComponentResult, UrlPatternInit};

struct UrlPatternData(UrlPattern);

impl HostData for UrlPatternData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn read_url_pattern_init(vm: &mut Vm, h: Handle) -> UrlPatternInit {
    let mut opt = |k: &str| {
        get_prop(vm, h, k)
            .ok()
            .filter(|v| !v.is_undefined())
            .map(|v| vm.format_value(v))
    };
    UrlPatternInit {
        protocol: opt("protocol"),
        username: opt("username"),
        password: opt("password"),
        hostname: opt("hostname"),
        port: opt("port"),
        pathname: opt("pathname"),
        search: opt("search"),
        hash: opt("hash"),
        base_url: opt("baseURL"),
    }
}

pub(super) fn url_pattern_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let input = arg(args, 0);
    let base_opt = (!arg(args, 1).is_undefined()).then(|| arg_str(vm, args, 1));
    let compiled = if let Some(h) = input.as_handle()
        && h.kind() == HeapKind::Object
    {
        let mut init = read_url_pattern_init(vm, h);
        if init.base_url.is_none() {
            init.base_url = base_opt;
        }
        UrlPattern::from_init(&init)
    } else {
        UrlPattern::new(&vm.format_value(input), base_opt.as_deref())
    }
    .map_err(|e| type_error(&e.to_string()))?;
    let obj = install_host_data_object(vm, vm.object_proto(), UrlPatternData(compiled))?;
    define_method(vm, obj, "test", Box::new(url_pattern_test))?;
    define_method(vm, obj, "exec", Box::new(url_pattern_exec))?;
    for prop in ["protocol", "hostname", "port", "pathname", "search", "hash"] {
        define_accessor(
            vm,
            obj,
            prop,
            Some(Box::new(move |vm, this, _| {
                let s = {
                    let p = &get_this_data::<UrlPatternData>(vm, this)
                        .ok_or_else(|| type_error("invalid URLPattern"))?
                        .0;
                    match prop {
                        "protocol" => p.protocol(),
                        "hostname" => p.hostname(),
                        "port" => p.port(),
                        "pathname" => p.pathname(),
                        "search" => p.search(),
                        "hash" => p.hash(),
                        _ => "",
                    }
                    .to_owned()
                };
                js_str(vm, &s)
            })),
            None,
        )?;
    }
    Ok(JsValue::from_handle(obj))
}

fn url_pattern_test(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let input = arg(args, 0);
    let init_opt = if let Some(h) = input.as_handle()
        && h.kind() == HeapKind::Object
    {
        Some(read_url_pattern_init(vm, h))
    } else {
        None
    };
    let base = init_opt
        .is_none()
        .then(|| (!arg(args, 1).is_undefined()).then(|| arg_str(vm, args, 1)))
        .flatten();
    let input_str = init_opt.is_none().then(|| vm.format_value(input));
    let p = &get_this_data::<UrlPatternData>(vm, this)
        .ok_or_else(|| type_error("invalid URLPattern"))?
        .0;
    let matched = if let Some(init) = init_opt {
        p.test_init(&init)
    } else {
        p.test(input_str.as_deref().unwrap_or_default(), base.as_deref())
    };
    Ok(js_bool(matched))
}

fn component_to_js(vm: &mut Vm, comp: &UrlPatternComponentResult) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let input_v = js_str(vm, &comp.input)?;
    set_prop(vm, obj, "input", input_v)?;
    let groups = alloc_object(vm)?;
    for (k, v) in &comp.groups {
        let val = match v {
            Some(s) => js_str(vm, s)?,
            None => js_undef(),
        };
        set_prop(vm, groups, k, val)?;
    }
    set_prop(vm, obj, "groups", JsValue::from_handle(groups))?;
    Ok(JsValue::from_handle(obj))
}

fn url_pattern_exec(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let input = arg(args, 0);
    let init_opt = if let Some(h) = input.as_handle()
        && h.kind() == HeapKind::Object
    {
        Some(read_url_pattern_init(vm, h))
    } else {
        None
    };
    let base = init_opt
        .is_none()
        .then(|| (!arg(args, 1).is_undefined()).then(|| arg_str(vm, args, 1)))
        .flatten();
    let input_str = init_opt.is_none().then(|| vm.format_value(input));
    let res = {
        let p = &get_this_data::<UrlPatternData>(vm, this)
            .ok_or_else(|| type_error("invalid URLPattern"))?
            .0;
        if let Some(init) = init_opt {
            p.exec_init(&init)
        } else {
            p.exec(input_str.as_deref().unwrap_or_default(), base.as_deref())
        }
    };
    let Some(m) = res else {
        return Ok(js_null());
    };
    let out = alloc_object(vm)?;
    for (name, comp) in [
        ("protocol", &m.protocol),
        ("username", &m.username),
        ("password", &m.password),
        ("hostname", &m.hostname),
        ("port", &m.port),
        ("pathname", &m.pathname),
        ("search", &m.search),
        ("hash", &m.hash),
    ] {
        let cv = component_to_js(vm, comp)?;
        set_prop(vm, out, name, cv)?;
    }
    Ok(JsValue::from_handle(out))
}
