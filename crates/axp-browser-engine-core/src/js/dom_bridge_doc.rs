//! `Document` JS object construction, method wiring, and fast HTML-root lookups.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_constructors::{
    DOCUMENT_POSITION_CONSTANTS, NODE_TYPE_CONSTANTS, document_add_event_listener,
    document_dispatch_event, document_remove_event_listener, node_prepend,
};
use crate::js::dom_extras::{
    document_close, document_create_document, document_create_document_type,
    document_create_element_ns, document_create_html_document, document_element_from_point,
    document_get_document_element, document_get_elements_by_class_name,
    document_get_elements_by_name, document_get_elements_by_tag_name, document_get_head,
    document_get_title, document_open, document_set_title, document_write, document_writeln,
};
use crate::js::ecmar_rt::{
    alloc_object, arg, define_accessor, define_method, define_readonly_prop,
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
    alloc_dom_node, check_string_limit, document_get_element_by_id, document_query_selector,
    read_str_arg, with_bridge, wrap_opt_element,
};
pub(crate) use super::dom_bridge_cookie::{
    COOKIE_IN_PREFIX, COOKIE_SYNC_KEY, DocCookie, sync_cookies_from_local_storage_map,
};
use super::dom_bridge_cookie::{document_get_cookie, document_set_cookie};
use super::dom_html_insert::attach_doc_fragment_html_methods;
pub(crate) use super::dom_html_insert::{node_append_html, node_prepend_html};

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

#[derive(Clone, Copy)]
struct DocumentProtoInstalled;

fn doc_get_implementation(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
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
    Ok(JsValue::from_handle(impl_obj))
}

fn install_document_proto_once(vm: &mut Vm, doc_proto: Handle) -> EcmaResult<()> {
    if get_vm_data::<DocumentProtoInstalled>(vm).is_some() {
        return Ok(());
    }
    attach_document_methods(vm, doc_proto)?;
    let doc_name = js_str(vm, "#document")?;
    let compat = js_str(vm, "CSS1Compat")?;
    define_readonly_prop(vm, doc_proto, "nodeType", js_num(9.0))?;
    define_readonly_prop(vm, doc_proto, "nodeName", doc_name)?;
    define_readonly_prop(vm, doc_proto, "compatMode", compat)?;
    define_readonly_prop(vm, doc_proto, "parentNode", js_null())?;
    define_readonly_prop(vm, doc_proto, "parentElement", js_null())?;
    define_readonly_prop(vm, doc_proto, "ownerDocument", js_null())?;
    for &(k, v) in NODE_TYPE_CONSTANTS {
        define_readonly_prop(vm, doc_proto, k, js_num(v))?;
    }
    for &(k, v) in DOCUMENT_POSITION_CONSTANTS {
        define_readonly_prop(vm, doc_proto, k, js_num(v))?;
    }
    for name in STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, doc_proto, name, JsValue::null())?;
    }

    type DocGetter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, getter) in [
        ("implementation", doc_get_implementation as DocGetter),
        ("head", document_get_head),
        ("body", document_get_body),
        ("activeElement", document_get_body),
        ("documentElement", document_get_document_element),
        ("scrollingElement", document_get_document_element),
        ("firstElementChild", document_get_document_element),
        ("lastElementChild", document_get_document_element),
        ("childElementCount", document_get_child_element_count),
        ("children", document_get_children),
        ("readyState", document_get_ready_state),
        ("baseURI", document_get_base_uri),
        ("URL", document_get_base_uri),
        ("documentURI", document_get_base_uri),
        ("defaultView", document_get_default_view),
        ("referrer", document_get_referrer),
        ("currentScript", document_get_current_script),
        (
            "fullscreenElement",
            crate::js::focus_forms::doc_get_fullscreen_element,
        ),
    ] {
        define_accessor(vm, doc_proto, name, Some(Box::new(getter)), None)?;
    }
    for (name, getter, setter) in [
        (
            "title",
            document_get_title as DocGetter,
            document_set_title as DocGetter,
        ),
        ("cookie", document_get_cookie, document_set_cookie),
        ("domain", document_get_domain, document_set_domain),
    ] {
        define_accessor(
            vm,
            doc_proto,
            name,
            Some(Box::new(getter)),
            Some(Box::new(setter)),
        )?;
    }
    crate::js::ecmar_rt::set_vm_data(vm, DocumentProtoInstalled);
    Ok(())
}

/// Construct a JS `document` object bound to `doc_id` (`None` = main document, `Some(slot)` = iframe).
pub(crate) fn build_document_object_for(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Handle> {
    let doc_proto = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.document_proto)
        .or_else(|| vm.object_proto());
    if let Some(proto) = doc_proto
        && crate::js::dom_constructors::dom_interface_protos(vm)
            .and_then(|p| p.document_proto)
            .is_some()
    {
        install_document_proto_once(vm, proto)?;
    }
    let doc_obj = install_host_data_object(vm, doc_proto, DocumentHandle { doc_id })?;
    define_accessor(
        vm,
        doc_obj,
        "location",
        Some(Box::new(document_get_location)),
        Some(Box::new(document_set_location)),
    )?;
    attach_doc_fragment_html_methods(vm);
    crate::js::focus_forms::install_document_named_access(vm, doc_obj, doc_id)?;
    Ok(doc_obj)
}

fn attach_document_methods(vm: &mut Vm, doc_obj: Handle) -> EcmaResult<()> {
    use crate::js::{dom_extras as ex, dom_ranges as dr, focus_forms as ff};
    type DocMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: [(&str, DocMethod); 47] = [
        ("appendChild", crate::js::element::element_append_child),
        ("insertBefore", dr::element_insert_before_impl),
        ("removeChild", ex::element_remove_child),
        ("replaceChild", ex::el_replace_child),
        ("hasChildNodes", ex::node_has_child_nodes),
        ("getRootNode", node_get_root_node),
        ("compareDocumentPosition", ex::el_compare_document_position),
        ("getElementById", document_get_element_by_id),
        ("getElementsByTagName", document_get_elements_by_tag_name),
        (
            "getElementsByClassName",
            document_get_elements_by_class_name,
        ),
        ("getElementsByName", document_get_elements_by_name),
        ("querySelector", document_query_selector),
        ("querySelectorAll", document_query_selector_all),
        ("createElement", document_create_element),
        ("createElementNS", document_create_element_ns),
        ("createTextNode", |vm, t, a| {
            create_data_node(vm, t, a, false)
        }),
        ("createComment", |vm, t, a| create_data_node(vm, t, a, true)),
        ("createCDATASection", document_create_cdata_section),
        (
            "createProcessingInstruction",
            document_create_processing_instruction,
        ),
        ("createEvent", document_create_event),
        ("createDocumentFragment", document_create_document_fragment),
        ("importNode", dr::document_import_node),
        ("createRange", document_create_range),
        ("createTreeWalker", document_create_tree_walker),
        ("createNodeIterator", ff::document_create_node_iterator),
        ("getSelection", document_get_selection),
        (
            "queryCommandSupported",
            ff::document_query_command_supported,
        ),
        ("queryCommandEnabled", ff::document_query_command_enabled),
        ("execCommand", ff::document_exec_command),
        ("exitFullscreen", ff::doc_exit_fullscreen),
        ("caretRangeFromPoint", ff::doc_caret_range_from_point),
        ("caretPositionFromPoint", ff::doc_caret_position_from_point),
        ("hasFocus", |_, _, _| Ok(JsValue::from_bool(true))),
        ("elementFromPoint", document_element_from_point),
        ("addEventListener", document_add_event_listener),
        ("removeEventListener", document_remove_event_listener),
        ("dispatchEvent", document_dispatch_event),
        ("prepend", node_prepend),
        ("append", crate::js::dom_extras::element_append),
        ("appendHTML", node_append_html),
        ("appendHTMLUnsafe", node_append_html),
        ("prependHTML", node_prepend_html),
        ("prependHTMLUnsafe", node_prepend_html),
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

fn document_get_child_element_count(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_el = document_get_document_element(vm, this, args)?;
    Ok(js_num(if doc_el.is_nullish() { 0.0 } else { 1.0 }))
}

fn document_get_children(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    crate::js::live_collections::get_doc_children_cached(vm, this)
}

fn document_get_domain(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let domain = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return String::new();
        }
        if let Some(override_domain) = state.effective_domains.get(&doc_id) {
            return override_domain.clone();
        }
        let Some(url) = state.document_base_url_for(doc_id) else {
            return String::new();
        };
        let Ok(parsed) = url::Url::parse(url) else {
            return String::new();
        };
        if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss" | "ftp") {
            return String::new();
        }
        parsed.host_str().unwrap_or("").to_ascii_lowercase()
    })?;
    js_str(vm, &domain)
}

fn is_ip_host(host: &str) -> bool {
    let trimmed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    trimmed.parse::<std::net::IpAddr>().is_ok()
}

fn is_valid_domain_relaxation(current: &str, candidate: &str) -> bool {
    if candidate.is_empty()
        || candidate.starts_with('.')
        || candidate.ends_with('.')
        || candidate.contains('/')
        || candidate.contains(':')
        || candidate.chars().any(char::is_whitespace)
    {
        return false;
    }
    if candidate == current {
        return true;
    }
    if is_ip_host(current) || is_ip_host(candidate) {
        return false;
    }
    current.ends_with(&format!(".{candidate}"))
}

fn document_set_domain(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = read_str_arg(vm, args, 0);
    let candidate = raw.to_ascii_lowercase();
    let allowed = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return false;
        }
        let Some(url) = state.document_base_url_for(doc_id) else {
            return false;
        };
        let Ok(parsed) = url::Url::parse(url) else {
            return false;
        };
        if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss" | "ftp") {
            return false;
        }
        let Some(origin_host) = parsed.host_str() else {
            return false;
        };
        if origin_host.is_empty() {
            return false;
        }
        let current = state
            .effective_domains
            .get(&doc_id)
            .cloned()
            .unwrap_or_else(|| origin_host.to_ascii_lowercase());
        if !is_valid_domain_relaxation(&current, &candidate) {
            return false;
        }
        state.effective_domains.insert(doc_id, candidate);
        true
    })?;
    if !allowed {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Failed to set the 'domain' property on 'Document'",
        ));
    }
    Ok(js_undef())
}

fn document_get_current_script(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_bridge(vm, |state| {
        let (active_doc, slot, generation) = state.current_script?;
        if active_doc != doc_id {
            return None;
        }
        let dom = match doc_id {
            None => &state.dom,
            Some(id) => &state.child_frames.get(&id)?.dom,
        };
        dom.get_checked(slot, generation)?;
        Some(ElementHandle {
            doc_id,
            slot,
            generation,
        })
    })?;
    wrap_opt_element(vm, found)
}

pub(super) fn doc_is_opaque(
    state: &crate::js::dom_bridge::DomBridgeState,
    doc_id: Option<u32>,
) -> bool {
    doc_id
        .and_then(|id| state.child_frames.get(&id))
        .is_some_and(|c| c.opaque_origin)
}

pub(crate) fn extract_meta_referrer_policy(dom: &SlabDom) -> &str {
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

pub(crate) fn apply_referrer_policy(policy: &str, referrer_url: &str, target_url: &str) -> String {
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
        let fid = state
            .frame_tree
            .frame_id_for_doc(doc_id)
            .unwrap_or_else(|| state.frame_tree.root_frame_id());
        if let Some(node) = state.frame_tree.node(fid)
            && !node.referrer.is_empty()
        {
            return node.referrer.clone();
        }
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

fn document_create_element(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw_tag = crate::js::web_apis::arg_str_cow(vm, args, 0);
    if !crate::js::dom_extras::is_valid_element_local_name(&raw_tag) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid tag name",
        ));
    }
    let tag: String = if raw_tag.bytes().any(|b| b.is_ascii_uppercase()) {
        raw_tag.to_ascii_lowercase()
    } else {
        raw_tag.into_owned()
    };
    let is_attr = if args.len() > 1 {
        args.get(1)
            .and_then(|v| v.as_handle())
            .and_then(|o| vm.get_property(JsValue::from_handle(o), "is").ok())
            .filter(|v| !v.is_undefined() && !v.is_null())
            .map(|v| vm.format_value(v))
    } else {
        None
    };
    let is_custom = tag.contains('-') || is_attr.is_some();
    let is_script = tag == "script";
    let handle = with_bridge(vm, |state| {
        check_string_limit(&tag, state.limits.max_string_bytes, "tag name")?;
        if state.created_elements >= state.limits.max_created_elements {
            return Ok(None);
        }
        let Some((dom, mutated, _, _)) = state.target_dom_mut_parts(doc_id) else {
            return Err(ecmar::EcmaError::TypeError(
                "detached iframe document".into(),
            ));
        };
        let slot = dom.alloc_slot(NodeKind::Element { tag: tag.clone() }, Vec::new());
        let generation = if let Some(node) = dom.get_mut(slot) {
            if let Some(is_val) = is_attr {
                node.set_attr("is", is_val);
            }
            node.generation
        } else {
            0
        };
        *mutated = true;
        state.created_elements = state.created_elements.saturating_add(1);
        Ok(Some(ElementHandle {
            slot,
            generation,
            doc_id,
        }))
    })??
    .ok_or_else(|| crate::js::ecmar_rt::range_error("createElement limit exceeded"))?;
    let el_obj = crate::js::element::wrap_new_html_element(handle.clone(), &tag, vm)?;
    if is_script {
        crate::js::focus_forms::mark_script_force_async(vm, &handle);
    }
    if is_custom {
        crate::js::dom_constructors::try_upgrade_custom_element(vm, handle)?;
    }
    Ok(JsValue::from_handle(el_obj))
}

fn document_create_cdata_section(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error(
            "Failed to execute 'createCDATASection' on 'Document': 1 argument required",
        ));
    }
    let doc_id = read_doc_id(vm, this);
    let is_xml = with_bridge(vm, |state| state.xml_docs.contains(&doc_id))?;
    if !is_xml {
        return Err(throw_dom_exception(
            vm,
            "NotSupportedError",
            "The operation is not supported on HTML documents.",
        ));
    }
    let data = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&data, max_bytes, "CDATA section")?;
    if data.contains("]]>") {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "CDATA section data must not contain ']]>'.",
        ));
    }
    alloc_dom_node(
        vm,
        doc_id,
        NodeKind::CDataSection(data),
        "createCDATASection limit exceeded",
    )
}

fn document_create_processing_instruction(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if args.len() < 2 {
        return Err(type_error(
            "Failed to execute 'createProcessingInstruction' on 'Document': 2 arguments required",
        ));
    }
    let doc_id = read_doc_id(vm, this);
    let target = read_str_arg(vm, args, 0);
    let data = read_str_arg(vm, args, 1);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&target, max_bytes, "processing instruction target")?;
    check_string_limit(&data, max_bytes, "processing instruction data")?;
    if !crate::js::dom_extras::is_valid_xml_name(&target) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "The target provided is not a valid XML Name.",
        ));
    }
    if data.contains("?>") {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "Processing instruction data must not contain '?>'.",
        ));
    }
    alloc_dom_node(
        vm,
        doc_id,
        NodeKind::ProcessingInstruction { target, data },
        "createProcessingInstruction limit exceeded",
    )
}

fn create_data_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    comment: bool,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let text = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let label = if comment { "comment node" } else { "text node" };
    check_string_limit(&text, max_bytes, label)?;
    let (kind, msg) = if comment {
        (NodeKind::Comment(text), "createComment limit exceeded")
    } else {
        (NodeKind::Text(text), "createTextNode limit exceeded")
    };
    alloc_dom_node(vm, doc_id, kind, msg)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn document_first_element_child_and_children() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html class="dark-theme"><body><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var first = document.firstElementChild;
                var last = document.lastElementChild;
                document.getElementById("out").textContent = [
                    first === document.documentElement,
                    last === document.documentElement,
                    first.classList.contains("dark-theme"),
                    document.childElementCount,
                    document.children.length,
                    document.children[0] === document.documentElement,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval document parentNode getters");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|1|1|true"
        );
    }

    #[test]
    fn document_create_cdata_section_behavior() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [];
                try {
                    document.createCDATASection("foo");
                    out.push("html:no-throw");
                } catch (e) {
                    out.push("html:" + e.name);
                }
                var htmlDoc = document.implementation.createHTMLDocument("t");
                try {
                    htmlDoc.createCDATASection("foo");
                    out.push("implHtml:no-throw");
                } catch (e) {
                    out.push("implHtml:" + e.name);
                }
                var xmlDoc = document.implementation.createDocument(null, "root", null);
                try {
                    xmlDoc.createCDATASection();
                    out.push("missing:no-throw");
                } catch (e) {
                    out.push("missing:" + e.name);
                }
                try {
                    xmlDoc.createCDATASection("a]]>b");
                    out.push("bad:no-throw");
                } catch (e) {
                    out.push("bad:" + e.name);
                }
                var c = xmlDoc.createCDATASection("hello");
                out.push(c.nodeType);
                out.push(c.nodeName);
                out.push(c.data);
                out.push(c.nodeValue);
                out.push(c.textContent);
                out.push(c instanceof CDATASection);
                out.push(c instanceof Text);
                xmlDoc.documentElement.appendChild(c);
                var r = xmlDoc.createRange();
                r.setStart(c, 1);
                r.setEnd(c, 4);
                out.push(r.toString());
                var parsedXml = new DOMParser().parseFromString("<r/>", "text/xml");
                var pc = parsedXml.createCDATASection("x");
                out.push(pc.nodeType + ":" + pc.data);
                try {
                    new CDATASection();
                    out.push("ctor:no-throw");
                } catch (e) {
                    out.push("ctor:" + e.name);
                }
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval createCDATASection");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "html:NotSupportedError|implHtml:NotSupportedError|missing:TypeError|bad:InvalidCharacterError|4|#cdata-section|hello|hello|hello|true|true|ell|4:x|ctor:TypeError"
        );
    }

    #[test]
    fn create_processing_instruction_spec_semantics() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [];
                try {
                    document.createProcessingInstruction("foo");
                    out.push("missing:no-throw");
                } catch (e) {
                    out.push("missing:" + e.name);
                }
                try {
                    document.createProcessingInstruction("1bad", "data");
                    out.push("badtarget:no-throw");
                } catch (e) {
                    out.push("badtarget:" + e.name);
                }
                try {
                    document.createProcessingInstruction("ok", "a?>b");
                    out.push("baddata:no-throw");
                } catch (e) {
                    out.push("baddata:" + e.name);
                }
                var pi = document.createProcessingInstruction("my-target", "hello");
                out.push(pi.nodeType);
                out.push(pi.nodeName);
                out.push(pi.target);
                out.push(pi.data);
                out.push(pi.nodeValue);
                out.push(pi.textContent);
                out.push(pi instanceof ProcessingInstruction);
                out.push(pi instanceof CharacterData);
                out.push(pi instanceof Node);
                out.push(pi.substringData(1, 3));
                pi.appendData("!");
                pi.insertData(5, " world");
                pi.deleteData(0, 1);
                pi.replaceData(0, 4, "H");
                out.push(pi.data);
                var xmlDoc = document.implementation.createDocument(null, "root", null);
                var xmlPi = xmlDoc.createProcessingInstruction("somePI", "abc def");
                xmlDoc.appendChild(xmlPi);
                var s = new XMLSerializer().serializeToString(xmlPi);
                out.push(s);
                var r = xmlDoc.createRange();
                r.setStart(xmlPi, 1);
                r.setEnd(xmlPi, 4);
                out.push(r.startOffset + ":" + r.endOffset);
                var w = xmlDoc.createTreeWalker(xmlDoc, NodeFilter.SHOW_PROCESSING_INSTRUCTION);
                var found = w.nextNode();
                out.push(found === xmlPi);
                try {
                    new ProcessingInstruction();
                    out.push("ctor:no-throw");
                } catch (e) {
                    out.push("ctor:" + e.name);
                }
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval createProcessingInstruction");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "missing:TypeError|badtarget:InvalidCharacterError|baddata:InvalidCharacterError|7|my-target|my-target|hello|hello|hello|true|true|true|ell|H world!|<?somePI abc def?>|1:4|true|ctor:TypeError"
        );
    }

    #[test]
    fn document_domain_setter_validation() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [document.domain];
                document.domain = "SUB.EXAMPLE.TEST";
                out.push(document.domain);
                document.domain = "example.test";
                out.push(document.domain);
                for (var bad of ["other.test", "sub.example.test", "mple.test", "", "127.0.0.1"]) {
                    try {
                        document.domain = bad;
                        out.push("ok:" + bad);
                    } catch (e) {
                        out.push("err:" + e.name);
                    }
                }
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("https://sub.example.test/page"),
                None,
                &cache,
            )
            .expect("eval document.domain");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "sub.example.test|sub.example.test|example.test|err:SecurityError|err:SecurityError|err:SecurityError|err:SecurityError|err:SecurityError"
        );
    }

    #[test]
    fn document_domain_setter_rejects_ip_and_opaque() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [document.domain];
                document.domain = "127.0.0.1";
                out.push(document.domain);
                try {
                    document.domain = "0.0.1";
                    out.push("ip-suffix-ok");
                } catch (e) {
                    out.push("ip:" + e.name);
                }
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/"),
                None,
                &cache,
            )
            .expect("eval ip document.domain");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "127.0.0.1|127.0.0.1|ip:SecurityError"
        );

        let mut opaque_dom =
            parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut opaque_realm = FrameJsRealm::new(2);
        opaque_realm
            .eval_script(
                &mut opaque_dom,
                r#"
                var res;
                try {
                    document.domain = "example.test";
                    res = "no-throw";
                } catch (e) {
                    res = e.name;
                }
                document.getElementById("out").textContent = res;
                "#,
                JsLimits::default(),
                Some("about:blank"),
                None,
                &cache,
            )
            .expect("eval opaque document.domain");
        let out_slot = opaque_dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            opaque_dom.text_content(out_slot.slot_index),
            "SecurityError"
        );
    }

    #[test]
    fn create_element_local_name_validation_and_webkit_matches() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [];
                for (var name of ["f<oo", "f}oo", "foo}", "\u0300", "FOO", ":"]) {
                    var el = document.createElement(name);
                    out.push(el.localName + ":" + (el.prefix === null));
                }
                for (var bad of ["", "1foo", "1:foo", "fo o", "}foo", "<foo", "foo>", "-foo", ".foo"]) {
                    try {
                        document.createElement(bad);
                        out.push("ok:" + bad);
                    } catch (e) {
                        out.push(e.name);
                    }
                }
                var d = document.createElement("div");
                d.className = "alpha";
                out.push(d.webkitMatchesSelector("div.alpha"));
                out.push(d.webkitMatchesSelector(".beta"));
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval createElement and webkitMatchesSelector");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "f<oo:true|f}oo:true|foo}:true|\u{0300}:true|foo:true|::true|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|InvalidCharacterError|true|false"
        );
    }

    #[test]
    fn document_named_form_and_form_named_control_access() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <form name="frm">
                    <input name="next2" value="ok"/>
                    <input name="dup" value="1"/>
                    <input name="dup" value="2"/>
                </form>
                <form name="title"><input name="x"/></form>
                <iframe id="frame1"></iframe>
                <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var f = document.frm;
                var ctrl = document.frm.next2;
                var dups = document.frm.dup;
                document.getElementById("out").textContent = [
                    f.tagName,
                    ctrl.tagName,
                    ctrl.getAttribute("value"),
                    dups.length,
                    dups[0].getAttribute("value"),
                    dups[1].getAttribute("value"),
                    typeof document.title,
                    document.frame1.tagName
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval document named form access");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "FORM|INPUT|ok|2|1|2|string|IFRAME"
        );
    }
}
