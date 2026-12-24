//! `Document` JS object construction, method wiring, and fast HTML-root lookups.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_constructors::{
    NODE_TYPE_CONSTANTS, document_add_event_listener, document_remove_event_listener,
};
use crate::js::dom_extras::{
    document_close, document_create_document, document_create_document_type,
    document_create_element_ns, document_create_html_document, document_element_from_point,
    document_get_document_element, document_get_elements_by_class_name,
    document_get_elements_by_tag_name, document_get_head, document_get_title, document_open,
    document_set_title, document_write, document_writeln,
};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    define_stateless_method, get_prop, get_vm_data, install_host_data_object, js_null, js_num,
    js_str, js_undef, set_prop, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, STANDARD_EVENT_HANDLER_PROPS, make_element_object, read_handle_from_value,
};
use crate::js::events::document_create_event;
use crate::js::iframe::{
    DocumentHandle, child_window_store_mut, read_doc_id, with_doc_dom, with_target_dom,
};
use crate::js::location::{
    document_get_base_uri, document_get_default_view, document_get_location,
    document_get_ready_state, document_set_location,
};
use crate::js::observer::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
};
use crate::js::web_apis::{document_query_selector_all, find_first_matching, slot_to_handle};

use super::dom_bridge::{
    check_string_limit, create_data_node, document_create_element, document_get_element_by_id,
    document_query_selector, with_bridge, wrap_opt_element,
};

const MAX_COOKIES_PER_ORIGIN: usize = 256;
const MAX_ANCESTOR_STEPS: usize = 65_536;

/// Rooted handle to the main frame's `document` JS object.
#[derive(Clone, Copy)]
pub(crate) struct MainDocumentHandle(pub(crate) Handle);

pub(crate) fn origin_from_url_str(url: Option<&str>) -> String {
    let Some(raw) = url else {
        return "null".to_owned();
    };
    url::Url::parse(raw).map_or_else(
        |_| "null".to_owned(),
        |u| {
            let o = u.origin();
            if o.is_tuple() {
                o.ascii_serialization()
            } else {
                "null".to_owned()
            }
        },
    )
}

/// Construct a JS `document` object bound to `doc_id` (`None` = main document, `Some(slot)` = iframe).
pub(crate) fn build_document_object_for(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Handle> {
    let impl_obj = alloc_object(vm)?;
    define_method(
        vm,
        impl_obj,
        "createHTMLDocument",
        Box::new(document_create_html_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocument",
        Box::new(document_create_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocumentType",
        Box::new(document_create_document_type),
    )?;
    let doc_obj = install_host_data_object(vm, vm.object_proto(), DocumentHandle { doc_id })?;
    attach_document_methods(vm, doc_obj)?;
    let doc_name = js_str(vm, "#document")?;
    let compat = js_str(vm, "CSS1Compat")?;
    define_readonly_prop(vm, doc_obj, "nodeType", js_num(9.0))?;
    define_readonly_prop(vm, doc_obj, "nodeName", doc_name)?;
    define_readonly_prop(vm, doc_obj, "compatMode", compat)?;
    define_readonly_prop(
        vm,
        doc_obj,
        "implementation",
        JsValue::from_handle(impl_obj),
    )?;
    for &(k, v) in NODE_TYPE_CONSTANTS {
        define_readonly_prop(vm, doc_obj, k, js_num(v))?;
    }
    for name in STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, doc_obj, name, JsValue::null())?;
    }

    type DocGetter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, getter) in [
        ("head", document_get_head as DocGetter),
        ("body", document_get_body),
        ("activeElement", document_get_body),
        ("documentElement", document_get_document_element),
        ("readyState", document_get_ready_state),
        ("baseURI", document_get_base_uri),
        ("URL", document_get_base_uri),
        ("documentURI", document_get_base_uri),
        ("defaultView", document_get_default_view),
        ("referrer", document_get_referrer),
    ] {
        define_accessor(vm, doc_obj, name, Some(Box::new(getter)), None)?;
    }
    for (name, getter, setter) in [
        (
            "location",
            document_get_location as DocGetter,
            document_set_location as DocGetter,
        ),
        ("title", document_get_title, document_set_title),
        ("cookie", document_get_cookie, document_set_cookie),
    ] {
        define_accessor(
            vm,
            doc_obj,
            name,
            Some(Box::new(getter)),
            Some(Box::new(setter)),
        )?;
    }
    Ok(doc_obj)
}

fn attach_document_methods(vm: &mut Vm, doc_obj: Handle) -> EcmaResult<()> {
    use crate::js::{dom_extras as ex, dom_ranges as dr, focus_forms as ff};
    type DocMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: [(&str, DocMethod); 30] = [
        ("appendChild", crate::js::element::element_append_child),
        ("insertBefore", dr::element_insert_before_impl),
        ("removeChild", ex::element_remove_child),
        ("replaceChild", ex::el_replace_child),
        ("hasChildNodes", ex::node_has_child_nodes),
        ("getRootNode", node_get_root_node),
        ("getElementById", document_get_element_by_id),
        ("getElementsByTagName", document_get_elements_by_tag_name),
        (
            "getElementsByClassName",
            document_get_elements_by_class_name,
        ),
        ("querySelector", document_query_selector),
        ("querySelectorAll", document_query_selector_all),
        ("createElement", document_create_element),
        ("createElementNS", document_create_element_ns),
        ("createTextNode", |vm, t, a| {
            create_data_node(vm, t, a, false)
        }),
        ("createComment", |vm, t, a| create_data_node(vm, t, a, true)),
        ("createEvent", document_create_event),
        ("createDocumentFragment", document_create_document_fragment),
        ("importNode", dr::document_import_node),
        ("createRange", document_create_range),
        ("createTreeWalker", document_create_tree_walker),
        ("createNodeIterator", ff::document_create_node_iterator),
        ("getSelection", document_get_selection),
        ("hasFocus", |_, _, _| Ok(JsValue::from_bool(true))),
        ("elementFromPoint", document_element_from_point),
        ("addEventListener", document_add_event_listener),
        ("removeEventListener", document_remove_event_listener),
        ("write", document_write),
        ("writeln", document_writeln),
        ("open", document_open),
        ("close", document_close),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, doc_obj, name, f)?;
    }
    Ok(())
}

fn document_get_selection(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(win) = vm.get_global("window").and_then(|v| v.as_handle()) else {
        return Ok(JsValue::null());
    };
    let sel_fn = get_prop(vm, win, "getSelection")?;
    vm.call_value(sel_fn, JsValue::from_handle(win), args)
}

fn find_child_tag(dom: &SlabDom, parent: u32, tag: &str) -> Option<u32> {
    dom.get(parent)?.children.iter().copied().find(|&c| {
        dom.get(c)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case(tag))
    })
}

fn find_html_child(dom: &SlabDom, tag: &str) -> Option<u32> {
    let html = find_child_tag(dom, dom.document_slot(), "html")?;
    find_child_tag(dom, html, tag)
}

pub(crate) fn find_head_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "head")
}

pub(crate) fn find_body_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "body")
}

pub(crate) fn find_title_slot_fast(dom: &SlabDom) -> Option<u32> {
    let is_title = |s: &NodeSlot| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"));
    find_head_slot_fast(dom)
        .and_then(|h| find_child_tag(dom, h, "title"))
        .or_else(|| find_first_matching(dom, is_title).map(|h| h.slot))
}

fn document_get_body(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_target_dom(vm, doc_id, |dom, _, _| {
        find_body_slot_fast(dom).and_then(|slot| slot_to_handle(dom, slot, doc_id))
    })?;
    wrap_opt_element(vm, found)
}

fn doc_is_opaque(state: &crate::js::dom_bridge::DomBridgeState, doc_id: Option<u32>) -> bool {
    doc_id
        .and_then(|id| state.child_frames.get(&id))
        .is_some_and(|c| c.opaque_origin)
}

fn document_get_cookie(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let origin = state.document_origin_for(doc_id);
        if origin == "null" {
            return Ok(String::new());
        }
        let Some(jar) = state.cookies_by_origin.get(&origin) else {
            return Ok(String::new());
        };
        if jar.is_empty() {
            return Ok(String::new());
        }
        let mut pairs: Vec<(&str, &str)> =
            jar.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
        Ok(pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; "))
    })?;
    match result {
        Ok(s) => js_str(vm, &s),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
}

fn parse_cookie_assignment(raw: &str) -> Option<(String, String, bool)> {
    let mut parts = raw.split(';');
    let pair = parts.next()?.trim();
    let (name, value) = match pair.split_once('=') {
        Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
        None => (String::new(), pair.to_owned()),
    };
    if name.is_empty() && value.is_empty() {
        return None;
    }
    let mut delete = false;
    for attr in parts {
        let attr = attr.trim();
        if let Some((k, v)) = attr.split_once('=') {
            let k_low = k.trim().to_ascii_lowercase();
            let v_trim = v.trim();
            if k_low == "max-age" {
                if let Ok(secs) = v_trim.parse::<i64>()
                    && secs <= 0
                {
                    delete = true;
                }
            } else if k_low == "expires" {
                let lower = v_trim.to_ascii_lowercase();
                if lower.contains("1970") || lower.contains("1999") || lower.contains("1980") {
                    delete = true;
                }
            }
        }
    }
    Some((name, value, delete))
}

fn document_set_cookie(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "cookie")?;
    let parsed = parse_cookie_assignment(&raw);
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let origin = state.document_origin_for(doc_id);
        if origin == "null" {
            return Ok(());
        }
        let Some((name, value, delete)) = parsed else {
            return Ok(());
        };
        let jar = state.cookies_by_origin.entry(origin).or_default();
        if delete {
            jar.remove(&name);
        } else if jar.contains_key(&name) || jar.len() < MAX_COOKIES_PER_ORIGIN {
            jar.insert(name, value);
        }
        Ok(())
    })?;
    match result {
        Ok(()) => Ok(js_undef()),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
}

fn extract_meta_referrer_policy(dom: &SlabDom) -> &str {
    let mut policy = "strict-origin-when-cross-origin";
    for slot in dom.iter_slots() {
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("meta"))
            && slot
                .attr("name")
                .is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer"))
            && let Some(content) = slot.attr("content")
        {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                policy = trimmed;
            }
        }
    }
    policy
}

fn strip_url_for_referrer(raw: &str) -> Option<url::Url> {
    let mut parsed = url::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.set_fragment(None);
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    Some(parsed)
}

fn apply_referrer_policy(policy: &str, referrer_url: &str, target_url: &str) -> String {
    let Some(ref_url) = strip_url_for_referrer(referrer_url) else {
        return String::new();
    };
    let target_parsed = url::Url::parse(target_url).ok();
    let same_origin = target_parsed
        .as_ref()
        .is_some_and(|t| t.origin().is_tuple() && ref_url.origin() == t.origin());
    let is_downgrade =
        ref_url.scheme() == "https" && target_parsed.as_ref().is_some_and(|t| t.scheme() == "http");
    let origin_only = || format!("{}/", ref_url.origin().ascii_serialization());
    let pol = policy.trim().to_ascii_lowercase();
    match pol.as_str() {
        "no-referrer" => String::new(),
        "unsafe-url" => ref_url.to_string(),
        "origin" => origin_only(),
        "same-origin" if same_origin => ref_url.to_string(),
        "same-origin" => String::new(),
        "strict-origin" if is_downgrade => String::new(),
        "strict-origin" => origin_only(),
        "no-referrer-when-downgrade" if is_downgrade => String::new(),
        "no-referrer-when-downgrade" => ref_url.to_string(),
        "origin-when-cross-origin" if same_origin => ref_url.to_string(),
        "origin-when-cross-origin" => origin_only(),
        _ => {
            if same_origin {
                ref_url.to_string()
            } else if is_downgrade {
                String::new()
            } else {
                origin_only()
            }
        }
    }
}

fn document_get_referrer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let referrer = with_bridge(vm, |state| {
        if doc_id.is_none() {
            return String::new();
        }
        let Some(parent_url) = state.base_url.as_deref() else {
            return String::new();
        };
        let target_url = state.document_base_url_for(doc_id).unwrap_or_default();
        let policy = state.dom_for(None).map_or(
            "strict-origin-when-cross-origin",
            extract_meta_referrer_policy,
        );
        apply_referrer_policy(policy, parent_url, target_url)
    })?;
    js_str(vm, &referrer)
}

/// Implementation of `Node.prototype.getRootNode(options)`.
pub(crate) fn node_get_root_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_handle_from_value(vm, this).is_none() {
        let is_doc = this
            .as_handle()
            .and_then(|h| vm.host_data::<DocumentHandle>(h))
            .is_some();
        return if is_doc {
            Ok(this)
        } else {
            Err(type_error("invalid Node receiver for getRootNode"))
        };
    }
    let Some(handle) = read_handle_from_value(vm, this) else {
        return Err(type_error("invalid Node receiver for getRootNode"));
    };
    let composed = arg(args, 0)
        .as_handle()
        .and_then(|h| get_prop(vm, h, "composed").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let root_info = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.get_checked(handle.slot, handle.generation)?;
        let mut cur = handle.slot;
        for _ in 0..MAX_ANCESTOR_STEPS {
            let node = state.dom.get(cur)?;
            if node.parent != NO_NODE {
                cur = node.parent;
                continue;
            }
            if composed
                && matches!(node.kind, NodeKind::ShadowRoot(_))
                && let Some(host) = node.shadow_host
            {
                cur = host;
                continue;
            }
            break;
        }
        let node = state.dom.get(cur)?;
        let is_doc = cur == state.dom.document_slot() || matches!(node.kind, NodeKind::Document);
        let is_shadow = matches!(node.kind, NodeKind::ShadowRoot(_));
        Some((
            ElementHandle {
                slot: cur,
                generation: node.generation,
                doc_id: handle.doc_id,
            },
            is_doc,
            is_shadow,
        ))
    })?;
    let Some((root_handle, is_doc, is_shadow)) = root_info else {
        return Ok(js_null());
    };
    if is_doc {
        return resolve_document_object(vm, root_handle.doc_id);
    }
    if is_shadow {
        return Ok(JsValue::from_handle(
            crate::js::shadow::make_shadow_root_object(root_handle, vm)?,
        ));
    }
    Ok(JsValue::from_handle(make_element_object(root_handle, vm)?))
}

fn resolve_document_object(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<JsValue> {
    if let Some(id) = doc_id {
        if let Some(existing) =
            child_window_store_mut(vm).and_then(|s| s.documents.get(&id).map(|(_, h)| *h))
        {
            return Ok(JsValue::from_handle(existing));
        }
        return Ok(JsValue::from_handle(build_document_object_for(
            vm,
            Some(id),
        )?));
    }
    if let Some(main) = get_vm_data::<MainDocumentHandle>(vm) {
        return Ok(JsValue::from_handle(main.0));
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}
