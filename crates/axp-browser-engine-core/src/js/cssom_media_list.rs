//! CSSOM `MediaList` object (`sheet.media`, `mediaRule.media`, `importRule.media`).

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    ValueIterKind, alloc_object, arg, arg_str, build_value_iterator, define_accessor,
    define_method, define_symbol_iterator, get_prop, get_property_with_receiver, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root,
    set_vm_data, type_error,
};
use crate::js::element::unwrap_proxy_target;
use crate::js::idl_core_ctors::core_iface_proto;

/// Host data attached to each `MediaList` target object.
#[derive(Debug, Default)]
pub(super) struct MediaListData {
    media: Vec<String>,
}

impl MediaListData {
    fn from_text(text: &str) -> Self {
        Self {
            media: parse_media_list(text),
        }
    }

    pub(super) fn serialize(&self) -> String {
        self.media.join(", ")
    }
}

impl HostData for MediaListData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct MediaListHandlerRoot(Handle);

fn ensure_media_list_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<MediaListHandlerRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(media_list_proxy_get))?;
    define_method(vm, handler, "set", Box::new(media_list_proxy_set))?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, MediaListHandlerRoot(handler));
    Ok(handler)
}

fn parse_media_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn media_list_data(vm: &Vm, val: JsValue) -> Option<&MediaListData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data::<MediaListData>(target)
}

fn media_list_data_mut(vm: &mut Vm, val: JsValue) -> Option<&mut MediaListData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data_mut::<MediaListData>(target)
}

/// Read the serialized `mediaText` from a `MediaList` JS handle.
pub(super) fn read_media_list_text(vm: &Vm, handle: Handle) -> String {
    let target = unwrap_proxy_target(vm, handle);
    vm.host_data::<MediaListData>(target)
        .map(MediaListData::serialize)
        .unwrap_or_default()
}

/// Build a live `MediaList` proxy object inheriting from `MediaList.prototype`.
pub(super) fn build_media_list(vm: &mut Vm, initial: &str) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "MediaList").or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, MediaListData::from_text(initial))?;
    define_accessor(
        vm,
        target,
        "mediaText",
        Some(Box::new(ml_get_media_text)),
        Some(Box::new(ml_set_media_text)),
    )?;
    define_accessor(vm, target, "length", Some(Box::new(ml_get_length)), None)?;
    define_method(vm, target, "item", Box::new(ml_item))?;
    define_method(vm, target, "appendMedium", Box::new(ml_append_medium))?;
    define_method(vm, target, "deleteMedium", Box::new(ml_delete_medium))?;
    define_method(vm, target, "toString", Box::new(ml_get_media_text))?;
    define_symbol_iterator(vm, target, Box::new(ml_iterator))?;

    let handler = ensure_media_list_handler(vm)?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn parse_index_key(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<usize>().ok()
}

fn media_list_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
    if let Some(idx) = parse_index_key(&prop) {
        let item = vm
            .host_data::<MediaListData>(target_obj)
            .and_then(|d| d.media.get(idx))
            .cloned();
        return match item {
            Some(s) => js_str(vm, &s),
            None => Ok(js_undef()),
        };
    }
    get_prop(vm, target_obj, &prop)
}

fn media_list_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
    if prop == "mediaText" {
        let text = arg_str(vm, args, 2);
        if let Some(data) = vm.host_data_mut::<MediaListData>(target_obj) {
            data.media = parse_media_list(&text);
        }
        return Ok(js_bool(true));
    }
    vm.set_property(target, &prop, arg(args, 2))?;
    Ok(js_bool(true))
}

fn ml_get_media_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = media_list_data(vm, this)
        .map(MediaListData::serialize)
        .unwrap_or_default();
    js_str(vm, &text)
}

fn ml_set_media_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    if let Some(data) = media_list_data_mut(vm, this) {
        data.media = parse_media_list(&raw);
    }
    Ok(js_undef())
}

fn ml_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = media_list_data(vm, this).map_or(0, |d| d.media.len());
    Ok(js_num(len as f64))
}

fn ml_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    if !n.is_finite() || n < 0.0 {
        return Ok(js_null());
    }
    let idx = n.trunc() as usize;
    let item = media_list_data(vm, this)
        .and_then(|d| d.media.get(idx))
        .cloned();
    match item {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

fn ml_append_medium(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error(
            "Failed to execute 'appendMedium' on 'MediaList': 1 argument required, but only 0 present.",
        ));
    }
    let medium = arg_str(vm, args, 0).trim().to_owned();
    if medium.is_empty() {
        return Ok(js_undef());
    }
    if let Some(data) = media_list_data_mut(vm, this)
        && !data.media.iter().any(|m| m.eq_ignore_ascii_case(&medium))
    {
        data.media.push(medium);
    }
    Ok(js_undef())
}

fn ml_delete_medium(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error(
            "Failed to execute 'deleteMedium' on 'MediaList': 1 argument required, but only 0 present.",
        ));
    }
    let medium = arg_str(vm, args, 0).trim().to_owned();
    if medium.is_empty() {
        return Ok(js_undef());
    }
    if let Some(data) = media_list_data_mut(vm, this) {
        data.media.retain(|m| !m.eq_ignore_ascii_case(&medium));
    }
    Ok(js_undef())
}

fn ml_iterator(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let items = media_list_data(vm, this)
        .map(|d| d.media.clone())
        .unwrap_or_default();
    build_value_iterator(vm, items, ValueIterKind::Values)
}
