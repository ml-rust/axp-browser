//! Full `window.location` object backed by `url::Url` parsing over frame URL state.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::dom::{NodeKind, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{check_string_limit, dispatch_window_event_obj, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_vm_data, js_str, js_undef, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{child_window_store, read_doc_id, with_doc_dom};

/// Register `location` on `window` and global scope.
pub(crate) fn install_location_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let loc = alloc_object(vm)?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(location_get_href)),
        Some(Box::new(location_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "protocol",
        Some(Box::new(location_get_protocol)),
        None,
    )?;
    define_accessor(vm, loc, "host", Some(Box::new(location_get_host)), None)?;
    define_accessor(
        vm,
        loc,
        "hostname",
        Some(Box::new(location_get_hostname)),
        None,
    )?;
    define_accessor(vm, loc, "port", Some(Box::new(location_get_port)), None)?;
    define_accessor(
        vm,
        loc,
        "pathname",
        Some(Box::new(location_get_pathname)),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(location_get_search)),
        Some(Box::new(location_set_search)),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(location_get_hash)),
        Some(Box::new(location_set_hash)),
    )?;
    define_accessor(vm, loc, "origin", Some(Box::new(location_get_origin)), None)?;
    define_method(vm, loc, "toString", Box::new(location_get_href))?;
    define_method(vm, loc, "assign", Box::new(location_assign))?;
    define_method(vm, loc, "replace", Box::new(location_replace))?;
    define_method(vm, loc, "reload", Box::new(location_reload))?;

    let val = JsValue::from_handle(loc);
    set_prop(vm, window_obj, "location", val)?;
    vm.set_global("location", val);
    Ok(())
}

fn current_url_string(vm: &Vm) -> EcmaResult<String> {
    with_bridge(vm, |state| {
        state
            .last_url
            .clone()
            .or_else(|| state.base_url.clone())
            .unwrap_or_else(|| "about:blank".to_owned())
    })
}

/// Resolve `raw` against `current` URL string as `location.href` / `assign` / `replace`.
pub(crate) fn compute_next_href(current: &str, raw: String) -> String {
    Url::parse(current)
        .ok()
        .and_then(|base| base.join(&raw).ok())
        .map_or(raw, |u| u.to_string())
}

/// Apply a query string update (`location.search = raw`) to `current`.
pub(crate) fn compute_next_search(current: &str, raw: &str) -> String {
    let trimmed = raw.strip_prefix('?').unwrap_or(raw);
    if let Ok(mut parsed) = Url::parse(current) {
        parsed.set_query((!trimmed.is_empty()).then_some(trimmed));
        parsed.to_string()
    } else {
        let (before_hash, hash) = match current.split_once('#') {
            Some((b, h)) => (b, format!("#{h}")),
            None => (current, String::new()),
        };
        let base = before_hash.split('?').next().unwrap_or(before_hash);
        if trimmed.is_empty() {
            format!("{base}{hash}")
        } else {
            format!("{base}?{trimmed}{hash}")
        }
    }
}

/// Apply a fragment update (`location.hash = raw`) to `current`.
pub(crate) fn compute_next_hash(current: &str, raw: &str) -> String {
    let trimmed = raw.strip_prefix('#').unwrap_or(raw);
    if let Ok(mut parsed) = Url::parse(current) {
        parsed.set_fragment((!trimmed.is_empty()).then_some(trimmed));
        parsed.to_string()
    } else {
        let base = current.split('#').next().unwrap_or(current);
        if trimmed.is_empty() {
            base.to_owned()
        } else {
            format!("{base}#{trimmed}")
        }
    }
}

fn location_set_href(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = current_url_string(vm)?;
    let next = compute_next_href(&current, raw);
    with_bridge(vm, |state| {
        state.last_url = Some(next);
    })?;
    Ok(js_undef())
}

fn location_assign(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    location_set_href(vm, this, args)
}

fn location_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    location_set_href(vm, this, args)
}

fn location_reload(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn location_set_search(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = current_url_string(vm)?;
    let next = compute_next_search(&current, &raw);
    with_bridge(vm, |state| {
        state.last_url = Some(next);
    })?;
    Ok(js_undef())
}

fn location_set_hash(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = current_url_string(vm)?;
    let next = compute_next_hash(&current, &raw);
    with_bridge(vm, |state| {
        state.last_url = Some(next);
    })?;
    Ok(js_undef())
}

/// Property getter for `document.readyState`.
pub(crate) fn document_get_ready_state(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    js_str(vm, "complete")
}

/// Property getter for `document.baseURI`.
pub(crate) fn document_get_base_uri(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = current_url_string(vm)?;
    js_str(vm, &url)
}

/// Property getter for `document.defaultView`.
pub(crate) fn document_get_default_view(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(vm.get_global("window").unwrap_or_else(JsValue::undefined))
}

/// Property getter for `document.location`.
pub(crate) fn document_get_location(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let child_win = read_doc_id(vm, this).and_then(|doc_id| {
        child_window_store(vm).and_then(|store| store.windows.get(&doc_id).map(|(_, w)| *w))
    });
    if let Some(win_handle) = child_win {
        return get_prop(vm, win_handle, "location");
    }
    Ok(vm.get_global("location").unwrap_or_else(JsValue::undefined))
}

/// Register the global `DOMParser` constructor on `window` and global scope.
pub(crate) fn install_dom_parser_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, _proto) = vm.create_constructor(Box::new(dom_parser_ctor))?;
    let ctor = JsValue::from_handle(ctor_h);
    set_prop(vm, window_obj, "DOMParser", ctor)?;
    vm.set_global("DOMParser", ctor);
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

fn clone_parsed_subtree(
    src_dom: &SlabDom,
    src_idx: u32,
    dst_dom: &mut SlabDom,
    dst_parent: u32,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(node) = src_dom.get(src_idx) else {
        return;
    };
    match &node.kind {
        NodeKind::Text(text) => {
            let slot = dst_dom.alloc_slot(NodeKind::Text(text.clone()), Vec::new());
            dst_dom.append_child(dst_parent, slot);
        }
        NodeKind::Element { tag } => {
            let slot =
                dst_dom.alloc_slot(NodeKind::Element { tag: tag.clone() }, node.attrs.clone());
            dst_dom.append_child(dst_parent, slot);
            for &child in &node.children {
                clone_parsed_subtree(src_dom, child, dst_dom, slot, depth.saturating_add(1));
            }
        }
        _ => {}
    }
}

fn dom_parser_parse_from_string(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let html = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "DOMParser.parseFromString")?;
    let active_doc = with_bridge(vm, |st| st.active_doc)?;
    let parsed = parse_html_chunked(&html);
    let body_children = parsed
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
        .map_or_else(Vec::new, |b| b.children.clone());
    let body_handle = with_doc_dom(vm, active_doc, |st| {
        let body_slot = st.dom.alloc_slot(
            NodeKind::Element {
                tag: "body".to_owned(),
            },
            Vec::new(),
        );
        for src_idx in body_children {
            clone_parsed_subtree(&parsed, src_idx, &mut st.dom, body_slot, 0);
        }
        let generation = st.dom.get(body_slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot: body_slot,
            generation,
            doc_id: active_doc,
        }
    })?;
    let body_obj = make_element_object(body_handle, vm)?;
    let doc_obj = alloc_object(vm)?;
    define_readonly_prop(vm, doc_obj, "body", JsValue::from_handle(body_obj))?;
    Ok(JsValue::from_handle(doc_obj))
}

const POST_MESSAGE_QUEUE_GLOBAL: &str = "__axp_post_message_queue";

#[derive(Default)]
struct PostMessageQueue {
    entries: Vec<(JsValue, String)>,
}

impl HostData for PostMessageQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(data, _) in &self.entries {
            visitor(data);
        }
    }
}

#[derive(Clone, Copy)]
struct PostMessageQueueRoot(Handle);

fn ensure_post_message_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<PostMessageQueueRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(PostMessageQueue::default()))?;
    vm.set_global(POST_MESSAGE_QUEUE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, PostMessageQueueRoot(holder));
    Ok(holder)
}

/// Install the realm-scoped `window.postMessage` queue.
pub(crate) fn install_post_message_queue(vm: &mut Vm) {
    let _ = ensure_post_message_queue(vm);
}

fn deliver_next_post_message(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let next = get_vm_data::<PostMessageQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<PostMessageQueue>(root.0))
        .and_then(|store| {
            if store.entries.is_empty() {
                None
            } else {
                Some(store.entries.remove(0))
            }
        });
    let Some((data, origin)) = next else {
        return Ok(js_undef());
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, data);
    let res = (|| -> EcmaResult<JsValue> {
        let source = vm.get_global("window").unwrap_or_else(JsValue::undefined);
        let ev = alloc_object(vm)?;
        let ev_val = JsValue::from_handle(ev);
        push_gc_root(vm, ev_val);
        let ev_type = js_str(vm, "message")?;
        let origin_val = js_str(vm, &origin)?;
        define_readonly_prop(vm, ev, "type", ev_type)?;
        define_readonly_prop(vm, ev, "data", data)?;
        define_readonly_prop(vm, ev, "origin", origin_val)?;
        define_readonly_prop(vm, ev, "source", source)?;
        dispatch_window_event_obj(vm, "message", ev_val)?;
        Ok(js_undef())
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Native `window.postMessage(data, targetOrigin)` scheduling async message delivery.
pub(crate) fn window_post_message(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let data = arg(args, 0);
    let current = current_url_string(vm)?;
    let origin = Url::parse(&current)
        .map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization());
    let root = ensure_post_message_queue(vm)?;
    if let Some(store) = vm.host_data_mut::<PostMessageQueue>(root) {
        store.entries.push((data, origin));
    }
    let cb = vm.alloc_host_method(Box::new(deliver_next_post_message))?;
    vm.enqueue_microtask(cb);
    Ok(js_undef())
}

fn location_get_href(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let href = Url::parse(&current).map_or(current, |u| u.to_string());
    js_str(vm, &href)
}

fn location_get_protocol(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let protocol =
        Url::parse(&current).map_or_else(|_| String::new(), |u| format!("{}:", u.scheme()));
    js_str(vm, &protocol)
}

fn location_get_host(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let host = Url::parse(&current).map_or_else(
        |_| String::new(),
        |u| {
            let Some(hostname) = u.host_str() else {
                return String::new();
            };
            match u.port() {
                Some(port) => format!("{hostname}:{port}"),
                None => hostname.to_owned(),
            }
        },
    );
    js_str(vm, &host)
}

fn location_get_hostname(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let hostname = Url::parse(&current)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    js_str(vm, &hostname)
}

fn location_get_port(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let port = Url::parse(&current)
        .ok()
        .and_then(|u| u.port().map(|p| p.to_string()))
        .unwrap_or_default();
    js_str(vm, &port)
}

fn location_get_pathname(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let pathname = if let Ok(parsed) = Url::parse(&current) {
        parsed.path().to_owned()
    } else {
        let stripped = current.split(['?', '#']).next().unwrap_or("/");
        if stripped.is_empty() {
            "/".to_owned()
        } else if stripped.starts_with('/') {
            stripped.to_owned()
        } else {
            format!("/{stripped}")
        }
    };
    js_str(vm, &pathname)
}

fn location_get_search(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let search = if let Ok(parsed) = Url::parse(&current) {
        parsed
            .query()
            .filter(|q| !q.is_empty())
            .map_or_else(String::new, |q| format!("?{q}"))
    } else {
        current
            .split('#')
            .next()
            .and_then(|before_hash| before_hash.split_once('?').map(|(_, q)| q))
            .filter(|q| !q.is_empty())
            .map_or_else(String::new, |q| format!("?{q}"))
    };
    js_str(vm, &search)
}

fn location_get_hash(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let hash = if let Ok(parsed) = Url::parse(&current) {
        parsed
            .fragment()
            .filter(|f| !f.is_empty())
            .map_or_else(String::new, |f| format!("#{f}"))
    } else {
        current
            .split_once('#')
            .map(|(_, f)| f)
            .filter(|f| !f.is_empty())
            .map_or_else(String::new, |f| format!("#{f}"))
    };
    js_str(vm, &hash)
}

fn location_get_origin(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = current_url_string(vm)?;
    let origin = Url::parse(&current)
        .map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization());
    js_str(vm, &origin)
}
