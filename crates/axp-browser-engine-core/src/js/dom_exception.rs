//! `DOMException` constructor, legacy numeric error codes, and prototype installation.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    DomExceptionProto, arg, arg_str, define_readonly_prop, js_num, make_dom_exception_obj,
    pin_internal_gc_root, populate_dom_exception_obj, set_prop,
};

pub(crate) const DOM_EXCEPTION_CODES: &[(&str, f64)] = &[
    ("INDEX_SIZE_ERR", 1.0),
    ("DOMSTRING_SIZE_ERR", 2.0),
    ("HIERARCHY_REQUEST_ERR", 3.0),
    ("WRONG_DOCUMENT_ERR", 4.0),
    ("INVALID_CHARACTER_ERR", 5.0),
    ("NO_DATA_ALLOWED_ERR", 6.0),
    ("NO_MODIFICATION_ALLOWED_ERR", 7.0),
    ("NOT_FOUND_ERR", 8.0),
    ("NOT_SUPPORTED_ERR", 9.0),
    ("INUSE_ATTRIBUTE_ERR", 10.0),
    ("INVALID_STATE_ERR", 11.0),
    ("SYNTAX_ERR", 12.0),
    ("INVALID_MODIFICATION_ERR", 13.0),
    ("NAMESPACE_ERR", 14.0),
    ("INVALID_ACCESS_ERR", 15.0),
    ("VALIDATION_ERR", 16.0),
    ("TYPE_MISMATCH_ERR", 17.0),
    ("SECURITY_ERR", 18.0),
    ("NETWORK_ERR", 19.0),
    ("ABORT_ERR", 20.0),
    ("URL_MISMATCH_ERR", 21.0),
    ("QUOTA_EXCEEDED_ERR", 22.0),
    ("TIMEOUT_ERR", 23.0),
    ("INVALID_NODE_TYPE_ERR", 24.0),
    ("DATA_CLONE_ERR", 25.0),
];

/// Map a standard `DOMException` error name to its legacy numeric `.code`.
#[must_use]
pub(crate) fn dom_exception_code(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

pub(crate) fn install_dom_exception(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, proto) = vm.create_constructor(Box::new(dom_exception_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "DOMException")?;
    if let Some(err_proto) = vm
        .get_global("Error")
        .and_then(|v| vm.get_property(v, "prototype").ok())
        .and_then(|p| p.as_handle())
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
        && let Some(mut o) = vm.heap.obj_mut(proto)
    {
        o.set_proto(Some(err_proto));
    }
    for &(k, v) in DOM_EXCEPTION_CODES {
        define_readonly_prop(vm, ctor_h, k, js_num(v))?;
        define_readonly_prop(vm, proto, k, js_num(v))?;
    }
    pin_internal_gc_root(vm, proto);
    vm.set_host_state(DomExceptionProto(proto));
    let ctor = JsValue::from_handle(ctor_h);
    let _ = vm.set_property(ctor, "prototype", JsValue::from_handle(proto));
    let _ = vm.define_property(
        proto,
        "constructor",
        ctor,
        ecmar::PropertyAttributes::new(true, false, true),
    );
    set_prop(vm, window_obj, "DOMException", ctor)?;
    vm.set_global("DOMException", ctor);
    Ok(())
}

fn dom_exception_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let read_opt = |idx: usize, fallback: &str, label: &str| -> EcmaResult<String> {
        if arg(args, idx).is_undefined() {
            return Ok(fallback.to_owned());
        }
        let s = arg_str(vm, args, idx);
        check_string_limit(&s, max_bytes, label)?;
        Ok(s)
    };
    let message = read_opt(0, "", "DOMException message")?;
    let name = read_opt(1, "Error", "DOMException name")?;
    if let Some(obj) = this
        .as_handle()
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
    {
        populate_dom_exception_obj(vm, obj, &name, &message)
    } else {
        make_dom_exception_obj(vm, &name, &message)
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    #[test]
    fn dom_exception_prototype_constructor_matches_window_ctor() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const e = new DOMException("bad", "InvalidCharacterError");
            const desc = Object.getOwnPropertyDescriptor(DOMException.prototype, "constructor");
            const ok = (
                DOMException.prototype.constructor === DOMException &&
                e.constructor === DOMException &&
                desc.writable === true &&
                desc.enumerable === false &&
                desc.configurable === true
            );
            document.getElementById("out").textContent = String(ok);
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
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "true");
    }
}
