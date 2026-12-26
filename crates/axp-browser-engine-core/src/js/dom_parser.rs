//! Global `DOMParser`, `Document.parseHTMLUnsafe`, and `navigator.*ProtocolHandler` bindings.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_method, define_readonly_prop, define_stateless_method, get_prop,
    js_str, js_undef, set_prop, throw_dom_exception, type_error,
};
use crate::js::location::current_url_string;

/// Register the global `DOMParser` constructor on `window` and global scope.
pub(crate) fn install_dom_parser_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, proto) = vm.create_constructor(Box::new(dom_parser_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "DOMParser")?;
    let ctor = JsValue::from_handle(ctor_h);
    set_prop(vm, window_obj, "DOMParser", ctor)?;
    vm.set_global("DOMParser", ctor);
    install_dom_parser_extras(vm, window_obj)?;
    Ok(())
}

fn is_safelisted_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "bitcoin"
            | "ftp"
            | "ftps"
            | "geo"
            | "im"
            | "irc"
            | "ircs"
            | "magnet"
            | "mailto"
            | "matrix"
            | "mms"
            | "news"
            | "nntp"
            | "openpgp4fpr"
            | "sftp"
            | "sip"
            | "sms"
            | "smsto"
            | "ssh"
            | "tel"
            | "urn"
            | "webcal"
            | "wtai"
            | "xmpp"
    ) || scheme
        .strip_prefix("web+")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase()))
}

fn validate_protocol_handler(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<()> {
    if args.len() < 2 {
        return Err(type_error("registerProtocolHandler requires 2 arguments"));
    }
    let scheme = arg_str(vm, args, 0).to_ascii_lowercase();
    let raw_url = arg_str(vm, args, 1);
    if !is_safelisted_scheme(&scheme) {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Scheme is not safelisted for protocol handler registration.",
        ));
    }
    if !raw_url.contains("%s") {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "Handler URL must contain '%s'.",
        ));
    }
    let base_url = current_url_string(vm)?;
    let parsed = Url::parse(&base_url)
        .ok()
        .and_then(|b| b.join(&raw_url).ok())
        .or_else(|| Url::parse(&raw_url).ok())
        .ok_or_else(|| throw_dom_exception(vm, "SyntaxError", "Invalid handler URL."))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Handler URL scheme must be http or https.",
        ));
    }
    if let Ok(doc_url) = Url::parse(&base_url)
        && doc_url.origin().is_tuple()
        && doc_url.origin() != parsed.origin()
    {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Handler URL must be same-origin with the document.",
        ));
    }
    Ok(())
}

fn navigator_register_protocol_handler(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    validate_protocol_handler(vm, args)?;
    Ok(js_undef())
}

fn document_parse_html_unsafe(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let html = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "Document.parseHTMLUnsafe")?;
    create_synthetic_parsed_document(vm, &html, "text/html", false)
}

fn install_dom_parser_extras(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    if let Some(doc_ctor) = get_prop(vm, window, "Document")
        .ok()
        .and_then(|v| v.as_handle())
    {
        let _ =
            define_stateless_method(vm, doc_ctor, "parseHTMLUnsafe", document_parse_html_unsafe);
    }
    let nav = match get_prop(vm, window, "navigator")
        .ok()
        .and_then(|v| v.as_handle())
    {
        Some(h) => h,
        None => {
            let h = alloc_object(vm)?;
            let nv = JsValue::from_handle(h);
            set_prop(vm, window, "navigator", nv)?;
            vm.set_global("navigator", nv);
            h
        }
    };
    define_stateless_method(
        vm,
        nav,
        "registerProtocolHandler",
        navigator_register_protocol_handler,
    )?;
    define_stateless_method(
        vm,
        nav,
        "unregisterProtocolHandler",
        navigator_register_protocol_handler,
    )?;
    Ok(())
}

fn dom_parser_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_method(
        vm,
        obj,
        "parseFromString",
        Box::new(dom_parser_parse_from_string),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn is_xml_mime_type(mime: &str) -> bool {
    matches!(
        mime.trim().to_ascii_lowercase().as_str(),
        "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml"
    )
}

/// Build a synthetic `Document` object populated from HTML or XML source.
pub(crate) fn create_synthetic_parsed_document(
    vm: &mut Vm,
    input: &str,
    mime: &str,
    is_xml: bool,
) -> EcmaResult<JsValue> {
    let caller_url = current_url_string(vm)?;
    let (new_doc_id, owner_doc_id) = with_bridge(vm, |state| {
        let mut id = 0xC000_0000u32;
        while state.child_frames.contains_key(&id) {
            id = id.wrapping_add(1).max(0xC000_0000);
        }
        let dom = if is_xml {
            let mut d = SlabDom::new();
            crate::js::dom_html_insert::parse_xml_into_dom(&mut d, input);
            state.xml_docs.insert(Some(id));
            d
        } else {
            parse_html_chunked(input)
        };
        state.child_frames.insert(
            id,
            crate::js::iframe::ChildFrameDoc {
                dom,
                url: caller_url,
                generation: 0,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts: true,
                inherited_origin_url: None,
            },
        );
        (id, state.active_doc)
    })?;
    if let Some(store) = crate::js::iframe::child_window_store_mut(vm) {
        store.synthetic_doc_owners.insert(new_doc_id, owner_doc_id);
    }
    let doc_h = crate::js::dom_bridge::build_document_object_for(vm, Some(new_doc_id))?;
    let proto_opt = crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| {
        if mime == "text/html" {
            p.html_document_proto.or(p.document_proto)
        } else {
            p.document_proto
        }
    });
    if let Some(proto_h) = proto_opt
        && let Some(mut obj) = vm.heap.obj_mut(doc_h)
    {
        obj.set_proto(Some(proto_h));
    }
    let ct_val = js_str(vm, mime)?;
    let utf8_val = js_str(vm, "UTF-8")?;
    define_readonly_prop(vm, doc_h, "contentType", ct_val)?;
    define_readonly_prop(vm, doc_h, "characterSet", utf8_val)?;
    define_readonly_prop(vm, doc_h, "charset", utf8_val)?;
    define_readonly_prop(vm, doc_h, "inputEncoding", utf8_val)?;
    Ok(JsValue::from_handle(doc_h))
}

fn dom_parser_parse_from_string(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let input = arg_str(vm, args, 0);
    let mime = arg_str(vm, args, 1).trim().to_ascii_lowercase();
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&input, max_bytes, "DOMParser.parseFromString")?;
    let is_xml = is_xml_mime_type(&mime);
    if !is_xml && mime != "text/html" {
        return Err(type_error(
            "Invalid MIME type for DOMParser.parseFromString",
        ));
    }
    create_synthetic_parsed_document(vm, &input, &mime, is_xml)
}
