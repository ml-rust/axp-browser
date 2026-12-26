//! Standalone `CSSStyleDeclaration` objects for CSSOM rules (`CSSStyleRule`,
//! `CSSKeyframeRule`, `CSSFontFaceRule`).

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, get_prop,
    get_property_with_receiver, get_vm_data, install_host_data_object, js_bool, js_num, js_str,
    js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::unwrap_proxy_target;

/// Host data attached to a standalone rule `CSSStyleDeclaration`.
#[derive(Debug, Default)]
struct RuleStyleData {
    decls: Vec<(String, String)>,
}

impl RuleStyleData {
    fn from_css(css: &str) -> Self {
        Self {
            decls: parse_declarations(css),
        }
    }

    fn serialize(&self) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.decls.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(k);
            out.push_str(": ");
            out.push_str(v);
            out.push(';');
        }
        out
    }

    fn get_value(&self, name: &str) -> &str {
        let key = name.trim();
        self.decls
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map_or("", |(_, v)| v.as_str())
    }

    fn set_value(&mut self, name: &str, value: &str) {
        let key = name.trim();
        let val = value.trim();
        if key.is_empty() {
            return;
        }
        if val.is_empty() {
            self.decls.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
            return;
        }
        let stored_key = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        if let Some((_, existing)) = self
            .decls
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            *existing = val.to_owned();
        } else {
            self.decls.push((stored_key, val.to_owned()));
        }
    }
}

impl HostData for RuleStyleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct RuleStyleHandlerRoot(Handle);

fn ensure_rule_style_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<RuleStyleHandlerRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(rule_style_proxy_get))?;
    define_method(vm, handler, "set", Box::new(rule_style_proxy_set))?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, RuleStyleHandlerRoot(handler));
    Ok(handler)
}

fn parse_declarations(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in css.split(';') {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        let stored_key = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        if let Some((_, existing)) = out
            .iter_mut()
            .find(|(ek, _): &&mut (String, String)| ek.eq_ignore_ascii_case(&stored_key))
        {
            *existing = val.to_owned();
        } else {
            out.push((stored_key, val.to_owned()));
        }
    }
    out
}

fn rule_style_data(vm: &Vm, val: JsValue) -> Option<&RuleStyleData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data::<RuleStyleData>(target)
}

fn rule_style_data_mut(vm: &mut Vm, val: JsValue) -> Option<&mut RuleStyleData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data_mut::<RuleStyleData>(target)
}

/// Read serialized `cssText` from a standalone rule `CSSStyleDeclaration`.
pub(super) fn read_rule_style_css(vm: &Vm, handle: Handle) -> String {
    let target = unwrap_proxy_target(vm, handle);
    vm.host_data::<RuleStyleData>(target)
        .map(RuleStyleData::serialize)
        .unwrap_or_default()
}

/// Build a standalone `CSSStyleDeclaration` proxy object initialized from `css`.
pub(super) fn build_rule_style_decl(vm: &mut Vm, css: &str) -> EcmaResult<Handle> {
    let proto = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.css_style_declaration_proto)
        .or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, RuleStyleData::from_css(css))?;
    define_accessor(
        vm,
        target,
        "cssText",
        Some(Box::new(rs_get_css_text)),
        Some(Box::new(rs_set_css_text)),
    )?;
    define_accessor(vm, target, "length", Some(Box::new(rs_get_length)), None)?;
    define_method(vm, target, "getPropertyValue", Box::new(rs_get_prop))?;
    define_method(vm, target, "setProperty", Box::new(rs_set_prop))?;
    define_method(vm, target, "removeProperty", Box::new(rs_remove_prop))?;
    define_method(vm, target, "item", Box::new(rs_item))?;
    let handler = ensure_rule_style_handler(vm)?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn rule_style_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == HeapKind::Symbol
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_undef());
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        return get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop = arg_str(vm, args, 1);
    if matches!(
        prop.as_str(),
        "getPropertyValue" | "setProperty" | "removeProperty" | "item" | "length" | "cssText"
    ) {
        return get_prop(vm, target_obj, &prop);
    }
    if prop.bytes().all(|b| b.is_ascii_digit())
        && let Ok(idx) = prop.parse::<usize>()
    {
        let key = vm
            .host_data::<RuleStyleData>(target_obj)
            .and_then(|d| d.decls.get(idx))
            .map(|(k, _)| k.clone());
        return match key {
            Some(k) => js_str(vm, &k),
            None => Ok(js_undef()),
        };
    }
    let kebab = camel_to_kebab(&prop);
    let val = vm
        .host_data::<RuleStyleData>(target_obj)
        .map(|d| d.get_value(&kebab).to_owned())
        .unwrap_or_default();
    js_str(vm, &val)
}

fn rule_style_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == HeapKind::Symbol
    {
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_bool(false));
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        vm.set_property(target, &sym_key, arg(args, 2))?;
        return Ok(js_bool(true));
    }
    let prop = arg_str(vm, args, 1);
    let val = arg_str(vm, args, 2);
    if prop == "cssText" {
        if let Some(data) = vm.host_data_mut::<RuleStyleData>(target_obj) {
            data.decls = parse_declarations(&val);
        }
        return Ok(js_bool(true));
    }
    let kebab = camel_to_kebab(&prop);
    if let Some(data) = vm.host_data_mut::<RuleStyleData>(target_obj) {
        data.set_value(&kebab, &val);
    }
    Ok(js_bool(true))
}

fn rs_get_css_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let css = rule_style_data(vm, this)
        .map(RuleStyleData::serialize)
        .unwrap_or_default();
    js_str(vm, &css)
}

fn rs_set_css_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    if let Some(data) = rule_style_data_mut(vm, this) {
        data.decls = parse_declarations(&raw);
    }
    Ok(js_undef())
}

fn rs_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = rule_style_data(vm, this).map_or(0, |d| d.decls.len());
    Ok(js_num(len as f64))
}

fn rs_get_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let val = rule_style_data(vm, this)
        .map(|d| d.get_value(&name).to_owned())
        .unwrap_or_default();
    js_str(vm, &val)
}

fn rs_set_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let val = arg_str(vm, args, 1);
    if let Some(data) = rule_style_data_mut(vm, this) {
        data.set_value(&name, &val);
    }
    Ok(js_undef())
}

fn rs_remove_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let old = {
        let Some(data) = rule_style_data_mut(vm, this) else {
            return js_str(vm, "");
        };
        let prev = data.get_value(&name).to_owned();
        data.set_value(&name, "");
        prev
    };
    js_str(vm, &old)
}

fn rs_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    if !n.is_finite() || n < 0.0 {
        return js_str(vm, "");
    }
    let idx = n.trunc() as usize;
    let key = rule_style_data(vm, this)
        .and_then(|d| d.decls.get(idx))
        .map(|(k, _)| k.clone())
        .unwrap_or_default();
    js_str(vm, &key)
}
