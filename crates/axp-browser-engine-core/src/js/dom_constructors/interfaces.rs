//! Prototype members for `HTMLDialogElement` and `CharacterData`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_bool, arg_str, define_accessor, define_method, get_prop, get_vm_data, js_bool, js_num,
    js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, read_element_handle, require_live_handle};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::active_doc_id;

/// Cached interface prototypes used when wrapping specific DOM node kinds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DomInterfaceProtos {
    pub(crate) dialog_proto: Option<Handle>,
    pub(crate) text_proto: Option<Handle>,
    pub(crate) cdata_section_proto: Option<Handle>,
    pub(crate) processing_instruction_proto: Option<Handle>,
    pub(crate) comment_proto: Option<Handle>,
    pub(crate) document_proto: Option<Handle>,
    pub(crate) doc_fragment_proto: Option<Handle>,
    pub(crate) doc_type_proto: Option<Handle>,
    pub(crate) node_list_proto: Option<Handle>,
    pub(crate) radio_node_list_proto: Option<Handle>,
    pub(crate) html_collection_proto: Option<Handle>,
}

/// Store interface prototypes installed during `install_dom_constructors`.
pub(super) fn store_interface_protos(vm: &mut Vm, protos: DomInterfaceProtos) {
    crate::js::dom_extras::install_std_node_protos(
        vm,
        protos.document_proto,
        protos.doc_type_proto,
        protos.text_proto,
        protos.doc_fragment_proto,
    );
    let _ = crate::js::live_collections::install_collection_protos(
        vm,
        protos.node_list_proto,
        protos.radio_node_list_proto,
        protos.html_collection_proto,
    );
    for h in [
        protos.dialog_proto,
        protos.text_proto,
        protos.cdata_section_proto,
        protos.processing_instruction_proto,
        protos.comment_proto,
        protos.document_proto,
        protos.doc_fragment_proto,
        protos.doc_type_proto,
        protos.node_list_proto,
        protos.radio_node_list_proto,
        protos.html_collection_proto,
    ]
    .into_iter()
    .flatten()
    {
        pin_internal_gc_root(vm, h);
    }
    set_vm_data(vm, protos);
    crate::js::dom_html_insert::attach_doc_fragment_html_methods(vm);
}

/// Retrieve cached interface prototypes, if installed.
pub(crate) fn dom_interface_protos(vm: &Vm) -> Option<DomInterfaceProtos> {
    get_vm_data::<DomInterfaceProtos>(vm).copied()
}

/// Install `HTMLDialogElement.prototype` members (`open`, `returnValue`, `show`, `showModal`, `close`).
pub(super) fn install_dialog_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "open",
        Some(Box::new(dialog_get_open)),
        Some(Box::new(dialog_set_open)),
    )?;
    define_accessor(
        vm,
        proto,
        "returnValue",
        Some(Box::new(dialog_get_return_value)),
        Some(Box::new(dialog_set_return_value)),
    )?;
    define_method(vm, proto, "show", Box::new(dialog_show))?;
    define_method(vm, proto, "showModal", Box::new(dialog_show_modal))?;
    define_method(vm, proto, "close", Box::new(dialog_close))?;
    Ok(())
}

/// Install `ProcessingInstruction.prototype` members (`target` and pseudo-attribute methods).
pub(super) fn install_processing_instruction_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(vm, proto, "target", Some(Box::new(pi_get_target)), None)?;
    define_method(vm, proto, "hasAttributes", Box::new(pi_has_attributes))?;
    define_method(vm, proto, "hasAttribute", Box::new(pi_has_attribute))?;
    define_method(vm, proto, "getAttribute", Box::new(pi_get_attribute))?;
    define_method(vm, proto, "setAttribute", Box::new(pi_set_attribute))?;
    define_method(vm, proto, "getAttributeNames", Box::new(pi_get_attr_names))?;
    define_method(vm, proto, "toggleAttribute", Box::new(pi_toggle_attribute))?;
    Ok(())
}

/// Install `CharacterData.prototype` members (`data`, `length`, `substringData`, `appendData`, `insertData`, `deleteData`, `replaceData`, `before`, `after`, `replaceWith`, `remove`, and `*HTML` methods).
pub(super) fn install_character_data_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "data",
        Some(Box::new(char_data_get_data)),
        Some(Box::new(char_data_set_data)),
    )?;
    define_accessor(
        vm,
        proto,
        "length",
        Some(Box::new(char_data_get_length)),
        None,
    )?;
    define_method(vm, proto, "substringData", Box::new(char_data_substring))?;
    define_method(vm, proto, "appendData", Box::new(char_data_append))?;
    define_method(vm, proto, "insertData", Box::new(char_data_insert))?;
    define_method(vm, proto, "deleteData", Box::new(char_data_delete))?;
    define_method(vm, proto, "replaceData", Box::new(char_data_replace))?;
    define_method(vm, proto, "before", Box::new(char_data_before))?;
    define_method(vm, proto, "after", Box::new(char_data_after))?;
    define_method(vm, proto, "replaceWith", Box::new(char_data_replace_with))?;
    define_method(vm, proto, "remove", Box::new(char_data_remove))?;
    use crate::js::dom_html_insert as hi;
    type M = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, f) in [
        ("beforeHTML", hi::node_before_html as M),
        ("beforeHTMLUnsafe", hi::node_before_html_unsafe),
        ("afterHTML", hi::node_after_html),
        ("afterHTMLUnsafe", hi::node_after_html_unsafe),
        ("replaceWithHTML", hi::node_replace_with_html),
        ("replaceWithHTMLUnsafe", hi::node_replace_with_html_unsafe),
    ] {
        define_method(vm, proto, name, Box::new(f))?;
    }
    Ok(())
}

pub(super) fn document_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_val = crate::js::dom_extras::document_create_document(vm, js_undef(), &[])?;
    if let Some(h) = doc_val.as_handle()
        && let Some(proto_h) = dom_interface_protos(vm).and_then(|p| p.document_proto)
        && let Some(mut obj) = vm.heap.obj_mut(h)
    {
        obj.set_proto(Some(proto_h));
    }
    Ok(doc_val)
}

pub(super) fn document_fragment_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let handle = with_doc_dom(vm, doc_id, |state| {
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let obj = crate::js::element::make_element_object(handle, vm)?;
    if let Some(proto_h) = dom_interface_protos(vm).and_then(|p| p.doc_fragment_proto)
        && let Some(mut js_obj) = vm.heap.obj_mut(obj)
    {
        js_obj.set_proto(Some(proto_h));
    }
    Ok(JsValue::from_handle(obj))
}

fn data_node_ctor(vm: &mut Vm, args: &[JsValue], comment: bool) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let raw = arg(args, 0);
    let text = if raw.is_undefined() {
        String::new()
    } else {
        vm.format_value(raw)
    };
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let label = if comment { "comment node" } else { "text node" };
    check_string_limit(&text, max_bytes, label)?;
    let (kind, msg) = if comment {
        (NodeKind::Comment(text), "Comment limit exceeded")
    } else {
        (NodeKind::Text(text), "Text limit exceeded")
    };
    crate::js::dom_bridge::alloc_dom_node(vm, doc_id, kind, msg)
}

pub(super) fn text_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    data_node_ctor(vm, args, false)
}

pub(super) fn comment_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    data_node_ctor(vm, args, true)
}

pub(super) fn range_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let doc_handle = with_doc_dom(vm, doc_id, |s| {
        let slot = s.dom.document_slot();
        let generation = s.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let inner = crate::js::dom_ranges::RangeInner {
        start_container: Some(doc_handle.clone()),
        start_offset: 0,
        end_container: Some(doc_handle),
        end_offset: 0,
        doc_id,
    };
    Ok(JsValue::from_handle(
        crate::js::dom_ranges::make_range_object(vm, inner)?,
    ))
}

fn dialog_get_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let open = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr("open").is_some())
    })?;
    Ok(js_bool(open))
}

fn dialog_set_open(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let open = arg_bool(vm, args, 0);
    set_dialog_open(vm, &handle, open)?;
    Ok(js_undef())
}

fn set_dialog_open(vm: &mut Vm, handle: &ElementHandle, open: bool) -> EcmaResult<bool> {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return false;
        };
        if node.generation != handle.generation {
            return false;
        }
        let was_open = node.attr("open").is_some();
        if open && !was_open {
            node.set_attr("open", String::new());
            state.dom_mutated = true;
        } else if !open && was_open {
            node.remove_attr("open");
            state.dom_mutated = true;
        }
        was_open
    })
}

fn dialog_get_return_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return js_str(vm, "");
    };
    let val = get_prop(vm, h, "__axp_return_value")?;
    if val.is_undefined() {
        js_str(vm, "")
    } else {
        js_str(vm, &vm.format_value(val))
    }
}

fn dialog_set_return_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(h) = this.as_handle() {
        let rv = arg_str(vm, args, 0);
        let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
        check_string_limit(&rv, max_bytes, "dialog returnValue")?;
        let val = js_str(vm, &rv)?;
        set_prop(vm, h, "__axp_return_value", val)?;
    }
    Ok(js_undef())
}

fn dialog_show(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let _ = set_dialog_open(vm, &handle, true)?;
    Ok(js_undef())
}

fn dialog_show_modal(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let _ = set_dialog_open(vm, &handle, true)?;
    Ok(js_undef())
}

fn dialog_close(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if let Some(rv_val) = args.first().copied()
        && !rv_val.is_undefined()
        && let Some(h) = this.as_handle()
    {
        let rv = vm.format_value(rv_val);
        let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
        check_string_limit(&rv, max_bytes, "dialog returnValue")?;
        let s = js_str(vm, &rv)?;
        set_prop(vm, h, "__axp_return_value", s)?;
    }
    let was_open = set_dialog_open(vm, &handle, false)?;
    if was_open {
        let _ = dispatch_event_on_handle(handle, "close", vm);
    }
    Ok(js_undef())
}

fn pi_get_target(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let target = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::ProcessingInstruction { target, .. } => Some(target.clone()),
            _ => None,
        }
    })?;
    let Some(t) = target else {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    };
    js_str(vm, &t)
}

fn parse_pi_attrs(data: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = data.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let name = rest[..eq].trim();
        let after_eq = rest[eq + 1..].trim_start();
        let Some(quote) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') else {
            break;
        };
        let body = &after_eq[quote.len_utf8()..];
        let Some(end_q) = body.find(quote) else { break };
        if !name.is_empty() {
            out.push((name.to_owned(), body[..end_q].to_owned()));
        }
        rest = body[end_q + quote.len_utf8()..].trim_start();
    }
    out
}

fn format_pi_attrs(attrs: &[(String, String)]) -> String {
    attrs
        .iter()
        .map(|(k, v)| format!("{k}=\"{v}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

fn require_pi_data(vm: &Vm, this: JsValue) -> EcmaResult<(ElementHandle, String)> {
    let handle = require_live_handle(vm, this)?;
    let data = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::ProcessingInstruction { data, .. } => Some(data.clone()),
            _ => None,
        }
    })?;
    let Some(d) = data else {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    };
    Ok((handle, d))
}

fn pi_has_attributes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, data) = require_pi_data(vm, this)?;
    Ok(js_bool(!parse_pi_attrs(&data).is_empty()))
}

fn pi_has_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, data) = require_pi_data(vm, this)?;
    let name = arg_str(vm, args, 0);
    Ok(js_bool(
        parse_pi_attrs(&data).iter().any(|(k, _)| k == &name),
    ))
}

fn pi_get_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, data) = require_pi_data(vm, this)?;
    let name = arg_str(vm, args, 0);
    match parse_pi_attrs(&data).into_iter().find(|(k, _)| k == &name) {
        Some((_, v)) => js_str(vm, &v),
        None => Ok(crate::js::ecmar_rt::js_null()),
    }
}

fn pi_set_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, data) = require_pi_data(vm, this)?;
    let name = arg_str(vm, args, 0);
    let value = arg_str(vm, args, 1);
    let mut attrs = parse_pi_attrs(&data);
    if let Some(entry) = attrs.iter_mut().find(|(k, _)| k == &name) {
        entry.1 = value;
    } else {
        attrs.push((name, value));
    }
    write_char_data(vm, &handle, format_pi_attrs(&attrs))?;
    Ok(js_undef())
}

fn pi_get_attr_names(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, data) = require_pi_data(vm, this)?;
    let attrs = parse_pi_attrs(&data);
    let mut items = Vec::with_capacity(attrs.len());
    for (k, _) in attrs {
        items.push(js_str(vm, &k)?);
    }
    Ok(JsValue::from_handle(crate::js::ecmar_rt::alloc_array(
        vm, items,
    )?))
}

fn pi_toggle_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, data) = require_pi_data(vm, this)?;
    let name = arg_str(vm, args, 0);
    let force = arg(args, 1);
    let mut attrs = parse_pi_attrs(&data);
    let idx = attrs.iter().position(|(k, _)| k == &name);
    let keep = if !force.is_undefined() {
        vm.is_truthy(force)
    } else {
        idx.is_none()
    };
    if keep && idx.is_none() {
        attrs.push((name, String::new()));
    } else if !keep && let Some(i) = idx {
        attrs.remove(i);
    }
    write_char_data(vm, &handle, format_pi_attrs(&attrs))?;
    Ok(js_bool(keep))
}

fn read_char_data(vm: &Vm, handle: &ElementHandle) -> EcmaResult<String> {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return String::new();
        };
        match &node.kind {
            NodeKind::Text(t)
            | NodeKind::CDataSection(t)
            | NodeKind::Comment(t)
            | NodeKind::ProcessingInstruction { data: t, .. } => t.clone(),
            _ => state.dom.text_content(handle.slot),
        }
    })
}

fn char_data_get_data(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let text = read_char_data(vm, &handle)?;
    js_str(vm, &text)
}

fn write_char_data(vm: &mut Vm, handle: &ElementHandle, text: String) -> EcmaResult<()> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "CharacterData.data")?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(buf)
                | NodeKind::CDataSection(buf)
                | NodeKind::Comment(buf)
                | NodeKind::ProcessingInstruction { data: buf, .. } => {
                    *buf = text;
                    state.dom_mutated = true;
                }
                _ => {}
            }
        }
    })
}

fn char_data_set_data(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let old_len = read_char_data(vm, &handle)?.encode_utf16().count();
    let text = arg_str(vm, args, 0);
    let new_len = text.encode_utf16().count();
    write_char_data(vm, &handle, text)?;
    crate::js::focus_forms::notify_ranges_replace_data(
        vm,
        handle.doc_id,
        handle.slot,
        0,
        old_len,
        new_len,
    );
    Ok(js_undef())
}

fn to_u32_arg(vm: &Vm, args: &[JsValue], idx: usize) -> usize {
    let Some(val) = args.get(idx).copied() else {
        return 0;
    };
    let n = vm.to_number(val);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let u = n.trunc().rem_euclid(4_294_967_296.0) as u32;
    u as usize
}

fn utf16_units_and_bounds(
    vm: &mut Vm,
    s: &str,
    offset: usize,
    count: Option<usize>,
    method: &str,
) -> EcmaResult<(Vec<u16>, usize, usize)> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let utf16_len = units.len();
    if offset > utf16_len {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "IndexSizeError",
            &format!(
                "Failed to execute '{method}' on 'CharacterData': The offset {offset} is larger than the node's length ({utf16_len})."
            ),
        ));
    }
    let end_u = match count {
        Some(c) => offset.saturating_add(c).min(utf16_len),
        None => offset,
    };
    Ok((units, offset, end_u))
}

fn char_data_substring(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let offset = to_u32_arg(vm, args, 0);
    let count = to_u32_arg(vm, args, 1);
    let cur = read_char_data(vm, &handle)?;
    let (units, start_u, end_u) =
        utf16_units_and_bounds(vm, &cur, offset, Some(count), "substringData")?;
    let slice = String::from_utf16_lossy(&units[start_u..end_u]);
    js_str(vm, &slice)
}

fn char_data_append(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let added = arg_str(vm, args, 0);
    let added_len = added.encode_utf16().count();
    let mut cur = read_char_data(vm, &handle)?;
    let old_len = cur.encode_utf16().count();
    cur.push_str(&added);
    write_char_data(vm, &handle, cur)?;
    crate::js::focus_forms::notify_ranges_replace_data(
        vm,
        handle.doc_id,
        handle.slot,
        old_len,
        0,
        added_len,
    );
    Ok(js_undef())
}

fn char_data_insert(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let offset = to_u32_arg(vm, args, 0);
    let data = arg_str(vm, args, 1);
    let data_len = data.encode_utf16().count();
    let cur = read_char_data(vm, &handle)?;
    let (mut units, start_u, _) = utf16_units_and_bounds(vm, &cur, offset, None, "insertData")?;
    units.splice(start_u..start_u, data.encode_utf16());
    write_char_data(vm, &handle, String::from_utf16_lossy(&units))?;
    crate::js::focus_forms::notify_ranges_replace_data(
        vm,
        handle.doc_id,
        handle.slot,
        start_u,
        0,
        data_len,
    );
    Ok(js_undef())
}

fn char_data_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let offset = to_u32_arg(vm, args, 0);
    let count = to_u32_arg(vm, args, 1);
    let cur = read_char_data(vm, &handle)?;
    let (mut units, start_u, end_u) =
        utf16_units_and_bounds(vm, &cur, offset, Some(count), "deleteData")?;
    units.drain(start_u..end_u);
    write_char_data(vm, &handle, String::from_utf16_lossy(&units))?;
    crate::js::focus_forms::notify_ranges_replace_data(
        vm,
        handle.doc_id,
        handle.slot,
        start_u,
        end_u.saturating_sub(start_u),
        0,
    );
    Ok(js_undef())
}

fn char_data_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let offset = to_u32_arg(vm, args, 0);
    let count = to_u32_arg(vm, args, 1);
    let data = arg_str(vm, args, 2);
    let data_len = data.encode_utf16().count();
    let cur = read_char_data(vm, &handle)?;
    let (mut units, start_u, end_u) =
        utf16_units_and_bounds(vm, &cur, offset, Some(count), "replaceData")?;
    units.splice(start_u..end_u, data.encode_utf16());
    write_char_data(vm, &handle, String::from_utf16_lossy(&units))?;
    crate::js::focus_forms::notify_ranges_replace_data(
        vm,
        handle.doc_id,
        handle.slot,
        start_u,
        end_u.saturating_sub(start_u),
        data_len,
    );
    Ok(js_undef())
}

fn char_data_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let text = read_char_data(vm, &handle)?;
    Ok(js_num(text.encode_utf16().count() as f64))
}

fn collect_arg_nodes(vm: &mut Vm, doc_id: Option<u32>, args: &[JsValue]) -> EcmaResult<Vec<u32>> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut slots = Vec::with_capacity(args.len());
    for &arg_val in args {
        if let Some(eh) = read_element_handle(vm, arg_val) {
            slots.push(eh.slot);
        } else {
            let text = vm.format_value(arg_val);
            check_string_limit(&text, max_bytes, "CharacterData text")?;
            let slot = with_doc_dom(vm, doc_id, |state| {
                state.dom_mutated = true;
                state.dom.alloc_slot(NodeKind::Text(text), Vec::new())
            })?;
            slots.push(slot);
        }
    }
    Ok(slots)
}

fn insert_relative_to(
    vm: &mut Vm,
    handle: &ElementHandle,
    args: &[JsValue],
    after: bool,
    remove_self: bool,
) -> EcmaResult<JsValue> {
    let parent_and_pos = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent = node.parent;
        let pos = state
            .dom
            .get(parent)?
            .children
            .iter()
            .position(|&c| c == handle.slot)?;
        Some((parent, pos))
    })?;
    let Some((parent, pos)) = parent_and_pos else {
        return Ok(js_undef());
    };
    let nodes = collect_arg_nodes(vm, handle.doc_id, args)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        let mut insert_at = if after { pos + 1 } else { pos };
        for child_slot in nodes {
            if child_slot == handle.slot {
                continue;
            }
            state.dom.detach(child_slot);
            let cur_pos = state
                .dom
                .get(parent)
                .and_then(|p| p.children.len().into())
                .unwrap_or(0);
            let clamped = insert_at.min(cur_pos);
            let ref_slot = state
                .dom
                .get(parent)
                .and_then(|p| p.children.get(clamped).copied())
                .unwrap_or(NO_NODE);
            if ref_slot == NO_NODE {
                state.dom.append_child(parent, child_slot);
            } else {
                let _ = state.dom.insert_before(parent, child_slot, ref_slot);
            }
            insert_at = insert_at.saturating_add(1);
        }
        if remove_self {
            state.dom.detach(handle.slot);
        }
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

pub(crate) fn char_data_before(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    insert_relative_to(vm, &handle, args, false, false)
}

pub(crate) fn char_data_after(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    insert_relative_to(vm, &handle, args, true, false)
}

pub(crate) fn char_data_replace_with(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    insert_relative_to(vm, &handle, args, false, true)
}

/// Insert `args` (nodes or strings) before the first child of `this`.
pub(crate) fn node_prepend(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let nodes = collect_arg_nodes(vm, parent.doc_id, args)?;
    if nodes.is_empty() {
        return Ok(js_undef());
    }
    with_doc_dom(vm, parent.doc_id, |state| {
        let Some(first_child) = state
            .dom
            .get_checked(parent.slot, parent.generation)
            .and_then(|n| n.children.first().copied())
        else {
            for child_slot in nodes {
                state.dom.detach(child_slot);
                state.dom.append_child(parent.slot, child_slot);
            }
            state.dom_mutated = true;
            return;
        };
        for child_slot in nodes {
            if child_slot == first_child || child_slot == parent.slot {
                continue;
            }
            state.dom.detach(child_slot);
            let _ = state
                .dom
                .insert_before(parent.slot, child_slot, first_child);
        }
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

fn char_data_remove(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.parent != NO_NODE)
        {
            state.dom.detach(handle.slot);
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    fn text_by_id(dom: &crate::dom::SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn dom_collections_support_item_method() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>.a { color: red; }</style></head><body>
                <div id="root" class="foo bar" data-x="1"><span class="a">one</span><span class="a">two</span></div>
                <div id="out"></div>
            </body></html>"#,
        );
        let script = r#"
            const root = document.getElementById('root');
            const qsa = document.querySelectorAll('span.a');
            const byTag = document.getElementsByTagName('span');
            const byCls = document.getElementsByClassName('a');
            const kids = root.children;
            const nodes = root.childNodes;
            const attrs = root.attributes;
            const cl = root.classList;
            const sheets = document.styleSheets;
            const rules = sheets.item(0) ? sheets.item(0).cssRules : null;
            const ok = (
                qsa.item(0).textContent === 'one' &&
                qsa.item(1).textContent === 'two' &&
                qsa.item(2) === null &&
                qsa.item(-1) === null &&
                qsa.item(NaN) === null &&
                byTag.item(0).textContent === 'one' &&
                byTag.item(9) === null &&
                byCls.item(1).textContent === 'two' &&
                kids.item(0).tagName === 'SPAN' &&
                kids.item(5) === null &&
                nodes.item(0).textContent === 'one' &&
                attrs.item(0) !== null &&
                cl.item(0) === 'foo' &&
                cl.item(1) === 'bar' &&
                cl.item(2) === null &&
                sheets.item(0) !== null &&
                sheets.item(1) === null &&
                rules !== null &&
                rules.item(0) !== null &&
                rules.item(9) === null
            );
            document.getElementById('out').textContent = String(ok);
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true");
    }

    #[test]
    fn html_dialog_element_supports_open_return_value_and_methods() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><dialog id="dlg"></dialog><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const dlg = document.getElementById('dlg');
            let closed = false;
            dlg.addEventListener('close', function() { closed = true; });
            const initClosed = (dlg instanceof HTMLDialogElement) &&
                (dlg instanceof HTMLElement) &&
                dlg.open === false &&
                dlg.returnValue === '';
            dlg.show();
            const afterShow = dlg.open === true && dlg.hasAttribute('open');
            dlg.close('first');
            const afterClose = dlg.open === false && !dlg.hasAttribute('open') &&
                dlg.returnValue === 'first' && closed === true;
            dlg.showModal();
            const afterModal = dlg.open === true;
            dlg.open = false;
            const afterSetOpen = dlg.open === false && !dlg.hasAttribute('open');
            document.getElementById('out').textContent =
                [initClosed, afterShow, afterClose, afterModal, afterSetOpen].join(':');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true:true:true:true:true");
    }

    #[test]
    fn add_event_listener_handles_null_undefined_and_event_listener_objects() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><button id="btn">go</button><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const btn = document.getElementById('btn');
            const et = new EventTarget();
            const ac = new AbortController();
            const xhr = new XMLHttpRequest();

            // null / undefined must be silent no-ops everywhere
            window.addEventListener('custom-noop', null);
            window.addEventListener('custom-noop', undefined);
            document.addEventListener('DOMContentLoaded', null);
            document.addEventListener('DOMContentLoaded', undefined);
            btn.addEventListener('click', null);
            btn.addEventListener('click', undefined);
            et.addEventListener('ping', null);
            et.addEventListener('ping', undefined);
            ac.signal.addEventListener('abort', null);
            ac.signal.addEventListener('abort', undefined);
            xhr.addEventListener('load', null);
            xhr.addEventListener('load', undefined);

            const log = [];
            const obj = {
                prefix: 'hit-',
                handleEvent: function(e) { log.push(this.prefix + e.type); }
            };
            btn.addEventListener('click', obj);
            btn.click();
            btn.removeEventListener('click', obj);
            btn.click();

            et.addEventListener('ping', obj);
            et.dispatchEvent(new Event('ping'));
            et.removeEventListener('ping', obj);
            et.dispatchEvent(new Event('ping'));

            window.addEventListener('win-ping', obj);
            window.dispatchEvent(new Event('win-ping'));
            window.removeEventListener('win-ping', obj);
            window.dispatchEvent(new Event('win-ping'));

            ac.signal.addEventListener('abort', obj);
            ac.abort();

            document.getElementById('out').textContent = log.join(',');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "hit-click,hit-ping,hit-win-ping,hit-abort"
        );
    }

    #[test]
    fn character_data_inheritance_and_child_node_mutations_work() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const host = document.getElementById('host');
            const t = document.createTextNode('hello');
            const c = document.createComment('note');
            const protoOk = (
                typeof CharacterData === 'function' &&
                (t instanceof CharacterData) &&
                (t instanceof Text) &&
                (t instanceof Node) &&
                (c instanceof CharacterData) &&
                (c instanceof Comment) &&
                (c instanceof Node)
            );
            host.appendChild(t);
            const data0 = t.data + ':' + t.length;
            t.data = 'world!';
            const data1 = t.data + ':' + t.length;
            t.before('A');
            t.after('B');
            const afterBA = host.textContent;
            t.replaceWith('X');
            const afterRep = host.textContent;
            host.appendChild(c);
            c.remove();
            const cRemoved = c.parentNode === null;
            document.getElementById('out').textContent =
                [protoOk, data0, data1, afterBA, afterRep, cRemoved].join('|');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "out"),
            "true|hello:5|world!:6|Aworld!B|AXB|true"
        );
    }

    #[test]
    fn element_child_node_methods_css_api_and_document_dispatch_event() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box"><span id="mid">M</span></div><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const box = document.getElementById('box');
            const mid = document.getElementById('mid');
            mid.before('B');
            mid.after('A');
            box.prepend('P');
            const seq = box.textContent;
            const rep = document.createElement('i');
            rep.textContent = 'R';
            mid.replaceWith(rep);
            const afterRep = box.textContent;
            let got = 'none';
            document.addEventListener('custom-ev', (e) => { got = e.detail; });
            const dispatched = document.dispatchEvent(new CustomEvent('custom-ev', { detail: 'ok' }));
            const cssOk = typeof CSS === 'object'
                && CSS.supports('display', 'grid') === true
                && CSS.supports('(display: flex)') === true
                && CSS.supports('display', 'bogus') === false
                && CSS.escape('.a#b') === '\\.a\\#b';
            document.getElementById('out').textContent =
                [seq, afterRep, dispatched, got, cssOk].join('|');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "PBMA|PBRA|true|ok|true");
    }

    #[test]
    fn text_split_text_splits_inserts_sibling_and_checks_bounds() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box">hello world</div><div id="out"></div></body></html>"#,
        );
        let script = r#"
            const box = document.getElementById('box');
            const t = box.firstChild;
            const tail = t.splitText(6);
            const splitOk = t.data === 'hello ' && tail.data === 'world' &&
                box.childNodes.length === 2 && box.childNodes[0] === t && box.childNodes[1] === tail;
            let errName = 'none';
            try { t.splitText(99); } catch (e) { errName = e.name; }
            document.getElementById('out').textContent = [splitOk, errName].join('|');
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "true|IndexSizeError");
    }
}
