//! CSSOM leaf at-rule objects (`CSSKeyframesRule`, `CSSKeyframeRule`,
//! `CSSFontFaceRule`, `CSSImportRule`, `CSSNamespaceRule`).

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, install_host_data_object, js_null, js_str, js_undef,
};
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto};

use super::cssom_media_list::{build_media_list, read_media_list_text};
use super::cssom_rule_style::{build_rule_style_decl, read_rule_style_css};
use super::cssom_rules::{
    FONT_FACE_RULE, IMPORT_RULE, KEYFRAME_RULE, KEYFRAMES_RULE, NAMESPACE_RULE, at_rule_keyword,
    attach_rule_common, split_rule_block, strip_at_prefix,
};
use super::cssom_sheet::{MAX_CSS_RULES, split_top_level_rules};

struct KeyframesRuleData {
    name: String,
    rules: Vec<String>,
    parent_sheet: Option<Handle>,
}

impl HostData for KeyframesRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(h) = self.parent_sheet {
            visitor(JsValue::from_handle(h));
        }
    }
}

struct KeyframeRuleData {
    key_text: String,
    style: Handle,
}

impl HostData for KeyframeRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.style));
    }
}

struct FontFaceRuleData {
    style: Handle,
}

impl HostData for FontFaceRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.style));
    }
}

struct ImportRuleData {
    href: String,
    media: Handle,
    layer_name: Option<String>,
    supports_text: Option<String>,
}

impl HostData for ImportRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.media));
    }
}

pub(super) fn build_keyframes_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (prelude, body) = split_rule_block(raw).unwrap_or((raw, ""));
    let kw = at_rule_keyword(prelude);
    let name = strip_at_prefix(prelude, &kw).to_owned();
    let rules = split_top_level_rules(body);
    let proto = core_iface_proto(vm, "CSSKeyframesRule");
    let obj = install_host_data_object(
        vm,
        proto,
        KeyframesRuleData {
            name,
            rules,
            parent_sheet,
        },
    )?;
    attach_rule_common(
        vm,
        obj,
        "CSSKeyframesRule",
        KEYFRAMES_RULE,
        parent_sheet,
        parent_rule,
    )?;
    define_accessor(
        vm,
        obj,
        "name",
        Some(Box::new(|vm, this, _| {
            let n = get_this_data::<KeyframesRuleData>(vm, this)
                .map(|d| d.name.clone())
                .unwrap_or_default();
            js_str(vm, &n)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0).trim().to_owned();
            if let Some(d) = get_this_data_mut::<KeyframesRuleData>(vm, this) {
                d.name = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        obj,
        "cssRules",
        Some(Box::new(keyframes_get_rules)),
        None,
    )?;
    define_method(vm, obj, "appendRule", Box::new(keyframes_append_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(keyframes_delete_rule))?;
    define_method(vm, obj, "findRule", Box::new(keyframes_find_rule))?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let out = get_this_data::<KeyframesRuleData>(vm, this)
                .map(|d| {
                    if d.rules.is_empty() {
                        format!("@keyframes {} {{ }}", d.name)
                    } else {
                        format!("@keyframes {} {{ {} }}", d.name, d.rules.join(" "))
                    }
                })
                .unwrap_or_default();
            js_str(vm, &out)
        })),
        None,
    )?;
    Ok(obj)
}

fn keyframes_get_rules(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let parent_rule = this.as_handle();
    let (rules, parent_sheet) = get_this_data::<KeyframesRuleData>(vm, this)
        .map(|d| (d.rules.clone(), d.parent_sheet))
        .unwrap_or_default();
    let mut items = Vec::with_capacity(rules.len());
    for raw in &rules {
        let kf = build_keyframe_rule(vm, raw, parent_sheet, parent_rule)?;
        items.push(JsValue::from_handle(kf));
    }
    Ok(JsValue::from_handle(alloc_dom_list(
        vm,
        items,
        "CSSRuleList",
    )?))
}

fn keyframes_append_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let rule = arg_str(vm, args, 0).trim().to_owned();
    if !rule.is_empty()
        && let Some(d) = get_this_data_mut::<KeyframesRuleData>(vm, this)
        && d.rules.len() < MAX_CSS_RULES
    {
        d.rules.push(rule);
    }
    Ok(js_undef())
}

fn normalize_keyframe_key(key: &str) -> String {
    match key.trim().to_ascii_lowercase().as_str() {
        "from" => "0%".to_owned(),
        "to" => "100%".to_owned(),
        other => other.to_owned(),
    }
}

fn keyframes_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = normalize_keyframe_key(&arg_str(vm, args, 0));
    if let Some(d) = get_this_data_mut::<KeyframesRuleData>(vm, this)
        && let Some(pos) = d.rules.iter().rposition(|raw| {
            split_rule_block(raw).is_some_and(|(k, _)| normalize_keyframe_key(k) == target)
        })
    {
        d.rules.remove(pos);
    }
    Ok(js_undef())
}

fn keyframes_find_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = normalize_keyframe_key(&arg_str(vm, args, 0));
    let parent_rule = this.as_handle();
    let found = get_this_data::<KeyframesRuleData>(vm, this).and_then(|d| {
        let raw = d.rules.iter().rev().find(|raw| {
            split_rule_block(raw).is_some_and(|(k, _)| normalize_keyframe_key(k) == target)
        })?;
        Some((raw.clone(), d.parent_sheet))
    });
    match found {
        Some((raw, sheet)) => Ok(JsValue::from_handle(build_keyframe_rule(
            vm,
            &raw,
            sheet,
            parent_rule,
        )?)),
        None => Ok(js_null()),
    }
}

fn build_keyframe_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (key, body) = split_rule_block(raw).unwrap_or((raw, ""));
    let style = build_rule_style_decl(vm, body)?;
    let proto = core_iface_proto(vm, "CSSKeyframeRule");
    let obj = install_host_data_object(
        vm,
        proto,
        KeyframeRuleData {
            key_text: key.to_owned(),
            style,
        },
    )?;
    attach_rule_common(
        vm,
        obj,
        "CSSKeyframeRule",
        KEYFRAME_RULE,
        parent_sheet,
        parent_rule,
    )?;
    define_accessor(
        vm,
        obj,
        "keyText",
        Some(Box::new(|vm, this, _| {
            let k = get_this_data::<KeyframeRuleData>(vm, this)
                .map(|d| d.key_text.clone())
                .unwrap_or_default();
            js_str(vm, &k)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0).trim().to_owned();
            if let Some(d) = get_this_data_mut::<KeyframeRuleData>(vm, this) {
                d.key_text = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_readonly_prop(vm, obj, "style", JsValue::from_handle(style))?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let out = get_this_data::<KeyframeRuleData>(vm, this)
                .map(|d| {
                    let body = read_rule_style_css(vm, d.style);
                    if body.is_empty() {
                        format!("{} {{ }}", d.key_text)
                    } else {
                        format!("{} {{ {} }}", d.key_text, body)
                    }
                })
                .unwrap_or_default();
            js_str(vm, &out)
        })),
        None,
    )?;
    Ok(obj)
}

pub(super) fn build_font_face_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (_, body) = split_rule_block(raw).unwrap_or((raw, ""));
    let style = build_rule_style_decl(vm, body)?;
    let proto = core_iface_proto(vm, "CSSFontFaceRule");
    let obj = install_host_data_object(vm, proto, FontFaceRuleData { style })?;
    attach_rule_common(
        vm,
        obj,
        "CSSFontFaceRule",
        FONT_FACE_RULE,
        parent_sheet,
        parent_rule,
    )?;
    define_readonly_prop(vm, obj, "style", JsValue::from_handle(style))?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let out = get_this_data::<FontFaceRuleData>(vm, this)
                .map(|d| {
                    let body = read_rule_style_css(vm, d.style);
                    if body.is_empty() {
                        "@font-face { }".to_owned()
                    } else {
                        format!("@font-face {{ {body} }}")
                    }
                })
                .unwrap_or_default();
            js_str(vm, &out)
        })),
        None,
    )?;
    Ok(obj)
}

fn strip_quotes(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
        .unwrap_or(t)
}

fn parse_url_or_string_token(raw: &str) -> (String, &str) {
    let s = raw.trim();
    if s.len() >= 4
        && s[..4].eq_ignore_ascii_case("url(")
        && let Some(end) = s.find(')')
    {
        return (strip_quotes(&s[4..end]).to_owned(), s[end + 1..].trim());
    }
    if let Some(q) = s.chars().next().filter(|&c| c == '"' || c == '\'')
        && let Some(end) = s[1..].find(q)
    {
        let idx = end + 1;
        return (s[1..idx].to_owned(), s[idx + 1..].trim());
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (s[..end].to_owned(), s[end..].trim())
}

fn parse_import_parts(raw: &str) -> (String, Option<String>, Option<String>, String) {
    let body = raw.trim().trim_end_matches(';').trim();
    let rest = strip_at_prefix(body, "import");
    let (href, mut rem) = parse_url_or_string_token(rest);
    let mut layer_name = None;
    let mut supports_text = None;
    if rem.len() >= 5 && rem[..5].eq_ignore_ascii_case("layer") {
        let after = rem[5..].trim_start();
        if let Some(inner) = after.strip_prefix('(')
            && let Some(end) = inner.find(')')
        {
            layer_name = Some(inner[..end].trim().to_owned());
            rem = inner[end + 1..].trim();
        } else if after.is_empty() || after.starts_with(char::is_whitespace) {
            layer_name = Some(String::new());
            rem = after.trim();
        }
    }
    if rem.len() >= 9
        && rem[..9].eq_ignore_ascii_case("supports(")
        && let Some(end) = find_matching_paren(&rem[8..])
    {
        supports_text = Some(rem[9..8 + end].trim().to_owned());
        rem = rem[8 + end + 1..].trim();
    }
    (href, layer_name, supports_text, rem.to_owned())
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn build_import_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (href, layer_name, supports_text, media_text) = parse_import_parts(raw);
    let media = build_media_list(vm, &media_text)?;
    let proto = core_iface_proto(vm, "CSSImportRule");
    let obj = install_host_data_object(
        vm,
        proto,
        ImportRuleData {
            href: href.clone(),
            media,
            layer_name: layer_name.clone(),
            supports_text: supports_text.clone(),
        },
    )?;
    attach_rule_common(
        vm,
        obj,
        "CSSImportRule",
        IMPORT_RULE,
        parent_sheet,
        parent_rule,
    )?;
    let href_val = js_str(vm, &href)?;
    let layer_val = match layer_name {
        Some(ref l) => js_str(vm, l)?,
        None => js_null(),
    };
    let supports_val = match supports_text {
        Some(ref s) => js_str(vm, s)?,
        None => js_null(),
    };
    define_readonly_prop(vm, obj, "href", href_val)?;
    define_readonly_prop(vm, obj, "media", JsValue::from_handle(media))?;
    define_readonly_prop(vm, obj, "styleSheet", js_null())?;
    define_readonly_prop(vm, obj, "layerName", layer_val)?;
    define_readonly_prop(vm, obj, "supportsText", supports_val)?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let out = get_this_data::<ImportRuleData>(vm, this)
                .map(|d| {
                    let mut s = format!("@import url(\"{}\")", d.href);
                    if let Some(ref l) = d.layer_name {
                        if l.is_empty() {
                            s.push_str(" layer");
                        } else {
                            s.push_str(&format!(" layer({l})"));
                        }
                    }
                    if let Some(ref sup) = d.supports_text {
                        s.push_str(&format!(" supports({sup})"));
                    }
                    let m = read_media_list_text(vm, d.media);
                    if !m.is_empty() {
                        s.push(' ');
                        s.push_str(&m);
                    }
                    s.push(';');
                    s
                })
                .unwrap_or_default();
            js_str(vm, &out)
        })),
        None,
    )?;
    Ok(obj)
}

pub(super) fn build_namespace_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let body = raw.trim().trim_end_matches(';').trim();
    let rest = strip_at_prefix(body, "namespace");
    let (prefix, uri) = if rest.starts_with("url(")
        || rest.starts_with("URL(")
        || rest.starts_with('"')
        || rest.starts_with('\'')
    {
        let (uri, _) = parse_url_or_string_token(rest);
        (String::new(), uri)
    } else if let Some((p, r)) = rest.split_once(char::is_whitespace) {
        let (uri, _) = parse_url_or_string_token(r);
        (p.trim().to_owned(), uri)
    } else {
        (String::new(), strip_quotes(rest).to_owned())
    };
    let obj = alloc_object(vm)?;
    attach_rule_common(
        vm,
        obj,
        "CSSNamespaceRule",
        NAMESPACE_RULE,
        parent_sheet,
        parent_rule,
    )?;
    let css_text = if prefix.is_empty() {
        format!("@namespace url(\"{uri}\");")
    } else {
        format!("@namespace {prefix} url(\"{uri}\");")
    };
    let ns_val = js_str(vm, &uri)?;
    let prefix_val = js_str(vm, &prefix)?;
    let css_val = js_str(vm, &css_text)?;
    define_readonly_prop(vm, obj, "namespaceURI", ns_val)?;
    define_readonly_prop(vm, obj, "prefix", prefix_val)?;
    define_readonly_prop(vm, obj, "cssText", css_val)?;
    Ok(obj)
}
