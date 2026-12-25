//! `Document` JS object construction, method wiring, and fast HTML-root lookups.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_constructors::{
    NODE_TYPE_CONSTANTS, document_add_event_listener, document_dispatch_event,
    document_remove_event_listener, node_prepend,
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
    alloc_dom_node, check_string_limit, document_get_element_by_id, document_query_selector,
    read_str_arg, with_bridge, wrap_opt_element,
};

const MAX_COOKIES_PER_HOST: usize = 180;
const MAX_COOKIE_BYTES: usize = 4_096;
const MAX_ANCESTOR_STEPS: usize = 65_536;
pub(crate) const COOKIE_SYNC_KEY: &str = "\0axp_cookie_sync";
pub(crate) const COOKIE_IN_PREFIX: &str = "\0axp_cookie_in:";
const PUBLIC_SUFFIXES: &str = concat!(
    "com org net io gov edu mil int dev app ai co uk au jp nz br cn de fr nl my sg xyz info me ",
    "co.uk org.uk ac.uk gov.uk net.uk com.au net.au org.au edu.au gov.au ",
    "co.jp or.jp ne.jp ac.jp go.jp co.nz net.nz org.nz com.br net.br org.br ",
    "com.cn net.cn org.cn com.my net.my org.my gov.my edu.my ",
    "com.sg net.sg org.sg gov.sg edu.sg co.in co.za co.kr com.hk com.tw ",
    "github.io pages.dev vercel.app amazonaws.com",
);

/// Non-`HttpOnly` cookie entry synced with the host `CookieJar`, keyed by `(scheme, host)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocCookie {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) domain: Option<String>,
    pub(crate) path: String,
    pub(crate) secure: bool,
    pub(crate) expires_at_unix: Option<i64>,
}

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
        ("domain", document_get_domain),
        ("referrer", document_get_referrer),
        ("currentScript", document_get_current_script),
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
    let methods: [(&str, DocMethod); 33] = [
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
        ("dispatchEvent", document_dispatch_event),
        ("prepend", node_prepend),
        ("append", crate::js::dom_extras::element_append),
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

fn document_get_domain(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let domain = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return String::new();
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

fn doc_is_opaque(state: &crate::js::dom_bridge::DomBridgeState, doc_id: Option<u32>) -> bool {
    doc_id
        .and_then(|id| state.child_frames.get(&id))
        .is_some_and(|c| c.opaque_origin)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn cookie_url_parts(raw_url: &str) -> Option<(String, String, String, bool)> {
    let parsed = url::Url::parse(raw_url).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let is_https = scheme == "https";
    Some((scheme, host, parsed.path().to_owned(), is_https))
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_matches('.').to_ascii_lowercase()
}

fn is_public_suffix(domain: &str) -> bool {
    let norm = normalize_domain(domain);
    !norm.is_empty() && PUBLIC_SUFFIXES.split(' ').any(|s| s == norm)
}

fn domain_matches_host(origin_host: &str, raw_domain: &str) -> bool {
    let domain = normalize_domain(raw_domain);
    if domain.is_empty() || is_public_suffix(&domain) {
        return false;
    }
    let is_ip = origin_host.parse::<std::net::IpAddr>().is_ok();
    origin_host == domain || (!is_ip && origin_host.ends_with(&format!(".{domain}")))
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    !cookie_path.is_empty()
        && (request_path == cookie_path
            || (request_path.starts_with(cookie_path)
                && (cookie_path.ends_with('/')
                    || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/'))))
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_owned();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(idx) => request_path[..idx].to_owned(),
    }
}

fn parse_imf_year_expired(val: &str) -> Option<i64> {
    let (_, rest) = val.trim().split_once(',')?;
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let m_str = parts.next()?;
    let year: i64 = parts.next()?.parse().ok()?;
    let hms = parts.next()?;
    let tz = parts.next()?;
    if !tz.eq_ignore_ascii_case("GMT") || !(1..=9999).contains(&year) || day == 0 {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(m_str))
        .map(|i| i64::try_from(i + 1).unwrap_or(1))?;
    let mut hp = hms.split(':');
    let h: i64 = hp.next()?.parse().ok()?;
    let m: i64 = hp.next()?.parse().ok()?;
    let s: i64 = hp.next()?.parse().ok()?;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days.checked_mul(86_400)?
        .checked_add(h * 3_600 + m * 60 + s)
}

fn parse_doc_cookie(
    raw: &str,
    host: &str,
    req_path: &str,
    is_https: bool,
    from_script: bool,
) -> Option<(DocCookie, bool)> {
    if raw.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return None;
    }
    let mut parts = raw.split(';');
    let pair = parts.next()?.trim();
    let (name, value) = match pair.split_once('=') {
        Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
        None => (String::new(), pair.to_owned()),
    };
    if (name.is_empty() && value.is_empty())
        || name
            .bytes()
            .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
        || name.len().saturating_add(value.len()) > MAX_COOKIE_BYTES
    {
        return None;
    }
    let mut domain = None;
    let mut path = default_cookie_path(req_path);
    let mut secure = false;
    let mut max_age: Option<i64> = None;
    let mut expires: Option<i64> = None;
    let mut same_site_none = false;
    for raw_attr in parts {
        let attr = raw_attr.trim();
        if attr.is_empty() {
            continue;
        }
        if let Some((k, v)) = attr.split_once('=') {
            let val = v.trim();
            if k.trim().eq_ignore_ascii_case("path") && val.starts_with('/') {
                path = val.to_owned();
            } else if k.trim().eq_ignore_ascii_case("domain") && !val.is_empty() {
                if !domain_matches_host(host, val) {
                    return None;
                }
                domain = Some(normalize_domain(val));
            } else if k.trim().eq_ignore_ascii_case("max-age") && !val.starts_with('+') {
                if let Ok(secs) = val.parse::<i64>() {
                    max_age = Some(secs);
                }
            } else if k.trim().eq_ignore_ascii_case("expires") {
                expires = parse_imf_year_expired(val);
            } else if k.trim().eq_ignore_ascii_case("expiresunix") && !from_script {
                expires = val.parse::<i64>().ok();
            } else if k.trim().eq_ignore_ascii_case("samesite") {
                same_site_none = val.eq_ignore_ascii_case("none");
            }
        } else if attr.eq_ignore_ascii_case("httponly") {
            return None;
        } else if attr.eq_ignore_ascii_case("secure") {
            secure = true;
        }
    }
    if (secure || name.starts_with("__Secure-") || name.starts_with("__Host-")) && !is_https {
        return None;
    }
    if same_site_none && !secure {
        return None;
    }
    if name.starts_with("__Host-") && (path != "/" || domain.is_some()) {
        return None;
    }
    let now = now_unix();
    let (delete, expires_at_unix) = match max_age {
        Some(secs) if secs <= 0 => (true, Some(0)),
        Some(secs) => (false, Some(now.saturating_add(secs))),
        None => match expires {
            Some(ts) if ts <= now => (true, Some(ts)),
            Some(ts) => (false, Some(ts)),
            None => (false, None),
        },
    };
    Some((
        DocCookie {
            name,
            value,
            domain,
            path,
            secure,
            expires_at_unix,
        },
        delete,
    ))
}

fn upsert_doc_cookie(
    cookies_by_host: &mut std::collections::HashMap<(String, String), Vec<DocCookie>>,
    key: (String, String),
    cookie: DocCookie,
    delete: bool,
) {
    let bucket = cookies_by_host.entry(key.clone()).or_default();
    let pos = bucket
        .iter()
        .position(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path);
    if delete {
        if let Some(i) = pos {
            bucket.remove(i);
        }
        if bucket.is_empty() {
            cookies_by_host.remove(&key);
        }
    } else if let Some(i) = pos {
        bucket[i] = cookie;
    } else if bucket.len() < MAX_COOKIES_PER_HOST {
        bucket.push(cookie);
    }
}

/// Strip internal cookie-sync entries from `local` before seeding `localStorage`,
/// updating `cookies_by_host` when the host sent an authoritative snapshot.
pub(crate) fn sync_cookies_from_local_storage_map(
    base_url: Option<&str>,
    cookies_by_host: &mut std::collections::HashMap<(String, String), Vec<DocCookie>>,
    local: &mut std::collections::HashMap<String, String>,
) {
    let has_sync = local.remove(COOKIE_SYNC_KEY).is_some();
    let mut lines = Vec::new();
    local.retain(|k, v| {
        if k.starts_with(COOKIE_IN_PREFIX) {
            lines.push(v.clone());
            false
        } else {
            true
        }
    });
    if !has_sync {
        return;
    }
    let Some(url) = base_url else {
        return;
    };
    let Some((scheme, host, req_path, is_https)) = cookie_url_parts(url) else {
        return;
    };
    let key = (scheme, host.clone());
    cookies_by_host.remove(&key);
    for line in lines {
        if let Some((cookie, delete)) = parse_doc_cookie(&line, &host, &req_path, is_https, false) {
            upsert_doc_cookie(cookies_by_host, key.clone(), cookie, delete);
        }
    }
}

fn document_get_cookie(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let Some(url) = state.document_base_url_for(doc_id) else {
            return Ok(String::new());
        };
        let Some((scheme, host, req_path, is_https)) = cookie_url_parts(url) else {
            return Ok(String::new());
        };
        let Some(jar) = state.cookies_by_host.get(&(scheme, host)) else {
            return Ok(String::new());
        };
        let now = now_unix();
        let mut matching: Vec<&DocCookie> = jar
            .iter()
            .filter(|c| {
                c.expires_at_unix.is_none_or(|ts| ts > now)
                    && (!c.secure || is_https)
                    && path_matches(&c.path, &req_path)
            })
            .collect();
        // RFC 6265 §5.4: cookies with longer paths come first.
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pairs: Vec<String> = matching
            .into_iter()
            .map(|c| {
                if c.name.is_empty() {
                    c.value.clone()
                } else {
                    format!("{}={}", c.name, c.value)
                }
            })
            .collect();
        Ok(pairs.join("; "))
    })?;
    match result {
        Ok(s) => js_str(vm, &s),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
}

fn document_set_cookie(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "cookie")?;
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let Some(url) = state.document_base_url_for(doc_id).map(str::to_owned) else {
            return Ok(());
        };
        let Some((scheme, host, req_path, is_https)) = cookie_url_parts(&url) else {
            return Ok(());
        };
        let Some((cookie, delete)) = parse_doc_cookie(&raw, &host, &req_path, is_https, true)
        else {
            return Ok(());
        };
        upsert_doc_cookie(&mut state.cookies_by_host, (scheme, host), cookie, delete);
        state.pending_cookie_writes.push((url, raw));
        Ok(())
    })?;
    match result {
        Ok(()) => Ok(js_undef()),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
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
    let raw_tag = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw_tag, max_bytes, "tag name")?;
    if !crate::js::dom_extras::is_valid_xml_name(&raw_tag) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid tag name",
        ));
    }
    let tag = raw_tag.to_ascii_lowercase();
    let is_custom = tag.contains('-');
    let el = alloc_dom_node(
        vm,
        doc_id,
        NodeKind::Element { tag },
        "createElement limit exceeded",
    )?;
    if is_custom && let Some(h) = read_handle_from_value(vm, el) {
        crate::js::dom_constructors::try_upgrade_custom_element(vm, h)?;
    }
    Ok(el)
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
