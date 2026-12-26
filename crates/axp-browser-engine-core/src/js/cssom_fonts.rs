//! `FontFace` constructor and `document.fonts` (`FontFaceSet`) bindings.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::font_face::{FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc};
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, install_host_data_object, js_bool, js_num, js_str, make_resolved_promise,
    set_prop, type_error,
};

#[derive(Default)]
struct FontSetState {
    registry: FontFaceRegistry,
}

impl HostData for FontSetState {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct FontFaceData {
    rule: FontFaceRule,
}

impl HostData for FontFaceData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `FontFace` and `document.fonts` (`FontFaceSet`).
pub(super) fn install_font_apis(vm: &mut Vm, window: Handle, doc: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(font_face_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "FontFace")?;
    let ctor_val = JsValue::from_handle(ctor);
    set_prop(vm, window, "FontFace", ctor_val)?;
    vm.set_global("FontFace", ctor_val);

    let set_obj = install_host_data_object(vm, vm.object_proto(), FontSetState::default())?;
    crate::js::ecmar_rt::define_to_string_tag(vm, set_obj, "FontFaceSet")?;
    define_accessor(vm, set_obj, "size", Some(Box::new(fonts_get_size)), None)?;
    define_accessor(
        vm,
        set_obj,
        "status",
        Some(Box::new(fonts_get_status)),
        None,
    )?;
    define_accessor(vm, set_obj, "ready", Some(Box::new(fonts_get_ready)), None)?;
    define_method(vm, set_obj, "check", Box::new(fonts_check))?;
    define_method(vm, set_obj, "load", Box::new(fonts_load))?;
    define_method(vm, set_obj, "add", Box::new(fonts_add))?;
    define_readonly_prop(vm, doc, "fonts", JsValue::from_handle(set_obj))?;
    Ok(())
}

fn extract_buffer_source_bytes(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let handle = val.as_handle()?;
    match vm.heap.cell(handle)? {
        ecmar::heap::CellRef::ArrayBuffer(ab) => Some(ab.data.clone()),
        ecmar::heap::CellRef::TypedArray(ta) => {
            let bytes = vm.heap.buffer_bytes(ta.buffer)?;
            let len = ta.length.checked_mul(ta.kind.byte_width())?;
            let end = ta.byte_offset.checked_add(len)?;
            bytes.get(ta.byte_offset..end).map(<[u8]>::to_vec)
        }
        _ => None,
    }
}

fn extract_font_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("url("))
        .and_then(|_| trimmed.get(4..))
        && let Some(end) = rest.find(')')
    {
        return rest[..end].trim().trim_matches(['"', '\'']).to_owned();
    }
    trimmed.to_owned()
}

fn decode_inline_data_font(url: &str) -> Option<Result<Vec<u8>, ()>> {
    if !url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let decoded = crate::js::data_url::decode_data_url(url, 16 * 1024 * 1024)
        .and_then(|resp| crate::font_decode::decode_web_font(&resp.body_bytes).ok());
    Some(decoded.ok_or(()))
}

fn font_face_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let family = arg_str(vm, args, 0)
        .trim()
        .trim_matches(['"', '\''])
        .to_owned();
    if family.is_empty() {
        return Err(type_error("FontFace requires a font family name"));
    }
    let source_arg = arg(args, 1);
    let (sources, load_state, bytes) =
        if let Some(raw_bytes) = extract_buffer_source_bytes(vm, source_arg) {
            match crate::font_decode::decode_web_font(&raw_bytes) {
                Ok(sfnt) => (Vec::new(), FontFaceLoadState::Loaded, Some(sfnt)),
                Err(_) => (Vec::new(), FontFaceLoadState::Error, None),
            }
        } else {
            let raw_source = arg_str(vm, args, 1);
            let url = extract_font_url(&raw_source);
            let src_list = if url.is_empty() {
                Vec::new()
            } else {
                vec![FontFaceSrc::Url {
                    url: url.clone(),
                    format: None,
                }]
            };
            if let Some(res) = decode_inline_data_font(&url) {
                match res {
                    Ok(sfnt) => (src_list, FontFaceLoadState::Loaded, Some(sfnt)),
                    Err(()) => (src_list, FontFaceLoadState::Error, None),
                }
            } else {
                (src_list, FontFaceLoadState::Unloaded, None)
            }
        };
    let rule = FontFaceRule {
        family: family.clone(),
        sources,
        weight_min: 400,
        weight_max: 400,
        italic: false,
        stretch_min: 100.0,
        stretch_max: 100.0,
        unicode_ranges: Vec::new(),
        load_state,
        bytes,
    };
    make_font_face_object(vm, rule)
}

fn make_font_face_object(vm: &mut Vm, rule: FontFaceRule) -> EcmaResult<JsValue> {
    let family = rule.family.clone();
    let obj = install_host_data_object(vm, vm.object_proto(), FontFaceData { rule })?;
    let fam_val = js_str(vm, &family)?;
    define_readonly_prop(vm, obj, "family", fam_val)?;
    define_accessor(
        vm,
        obj,
        "status",
        Some(Box::new(font_face_get_status)),
        None,
    )?;
    define_method(vm, obj, "load", Box::new(font_face_load))?;
    Ok(JsValue::from_handle(obj))
}

fn font_face_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let status =
        get_this_data::<FontFaceData>(vm, this).map_or("unloaded", |d| match d.rule.load_state {
            FontFaceLoadState::Unloaded => "unloaded",
            FontFaceLoadState::Loading => "loading",
            FontFaceLoadState::Loaded => "loaded",
            FontFaceLoadState::Error => "error",
        });
    js_str(vm, status)
}

fn font_face_load(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(d) = get_this_data_mut::<FontFaceData>(vm, this)
        && d.rule.load_state == FontFaceLoadState::Unloaded
    {
        if let Some(raw_bytes) = d.rule.bytes.clone() {
            match crate::font_decode::decode_web_font(&raw_bytes) {
                Ok(sfnt) => {
                    d.rule.bytes = Some(sfnt);
                    d.rule.load_state = FontFaceLoadState::Loaded;
                }
                Err(_) => {
                    d.rule.bytes = None;
                    d.rule.load_state = FontFaceLoadState::Error;
                }
            }
        } else if let Some(url) = d.rule.preferred_font_src_url().map(str::to_owned) {
            if let Some(res) = decode_inline_data_font(&url) {
                match res {
                    Ok(sfnt) => {
                        d.rule.bytes = Some(sfnt);
                        d.rule.load_state = FontFaceLoadState::Loaded;
                    }
                    Err(()) => {
                        d.rule.bytes = None;
                        d.rule.load_state = FontFaceLoadState::Error;
                    }
                }
            } else {
                d.rule.load_state = FontFaceLoadState::Loading;
            }
        } else {
            d.rule.load_state = FontFaceLoadState::Error;
        }
    }
    make_resolved_promise(vm, this)
}

fn fonts_get_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = get_this_data::<FontSetState>(vm, this).map_or(0, |s| s.registry.faces().len());
    Ok(js_num(len as f64))
}

fn fonts_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let loading = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry
            .faces()
            .iter()
            .any(|f| f.load_state == FontFaceLoadState::Loading)
    });
    js_str(vm, if loading { "loading" } else { "loaded" })
}

fn fonts_get_ready(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    make_resolved_promise(vm, this)
}

fn fonts_check(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let spec = arg_str(vm, args, 0);
    let lower = spec.to_ascii_lowercase();
    let ok = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry.faces().iter().any(|f| {
            f.load_state == FontFaceLoadState::Loaded
                && lower.contains(&f.family.to_ascii_lowercase())
        })
    });
    Ok(js_bool(ok))
}

fn fonts_load(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let spec = arg_str(vm, args, 0);
    let lower = spec.to_ascii_lowercase();
    let matching: Vec<FontFaceRule> = get_this_data::<FontSetState>(vm, this)
        .map(|s| {
            s.registry
                .faces()
                .iter()
                .filter(|f| lower.contains(&f.family.to_ascii_lowercase()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut items = Vec::with_capacity(matching.len());
    for rule in matching {
        items.push(make_font_face_object(vm, rule)?);
    }
    let arr = alloc_array(vm, items)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn fonts_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let face_val = arg(args, 0);
    let Some(rule) = get_this_data::<FontFaceData>(vm, face_val).map(|d| d.rule.clone()) else {
        return Err(type_error(
            "document.fonts.add requires a FontFace instance",
        ));
    };
    if let Some(state) = get_this_data_mut::<FontSetState>(vm, this) {
        state.registry.register(rule);
    }
    Ok(this)
}
