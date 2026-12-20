//! Full `window.location` object backed by `url::Url` parsing over frame URL state.

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use url::Url;

use crate::dom::{NodeKind, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{
    check_string_limit, dispatch_window_event, make_accessor_fn, with_bridge,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::{ChildWindowStore, read_doc_id, with_doc_dom};
use crate::js::web_std::enqueue_microtask;

/// Register `location` on `window` and global scope.
pub(crate) fn install_location_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let href_g = make_accessor_fn(context, "get href", 0, location_get_href);
    let href_s = make_accessor_fn(context, "set href", 1, location_set_href);
    let protocol_g = make_accessor_fn(context, "get protocol", 0, location_get_protocol);
    let host_g = make_accessor_fn(context, "get host", 0, location_get_host);
    let hostname_g = make_accessor_fn(context, "get hostname", 0, location_get_hostname);
    let port_g = make_accessor_fn(context, "get port", 0, location_get_port);
    let pathname_g = make_accessor_fn(context, "get pathname", 0, location_get_pathname);
    let search_g = make_accessor_fn(context, "get search", 0, location_get_search);
    let search_s = make_accessor_fn(context, "set search", 1, location_set_search);
    let hash_g = make_accessor_fn(context, "get hash", 0, location_get_hash);
    let hash_s = make_accessor_fn(context, "set hash", 1, location_set_hash);
    let origin_g = make_accessor_fn(context, "get origin", 0, location_get_origin);

    let location_obj = ObjectInitializer::new(context)
        .accessor(js_string!("href"), Some(href_g), Some(href_s), attrs)
        .accessor(js_string!("protocol"), Some(protocol_g), None, attrs)
        .accessor(js_string!("host"), Some(host_g), None, attrs)
        .accessor(js_string!("hostname"), Some(hostname_g), None, attrs)
        .accessor(js_string!("port"), Some(port_g), None, attrs)
        .accessor(js_string!("pathname"), Some(pathname_g), None, attrs)
        .accessor(js_string!("search"), Some(search_g), Some(search_s), attrs)
        .accessor(js_string!("hash"), Some(hash_g), Some(hash_s), attrs)
        .accessor(js_string!("origin"), Some(origin_g), None, attrs)
        .function(
            NativeFunction::from_fn_ptr(location_get_href),
            js_string!("toString"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(location_assign),
            js_string!("assign"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(location_replace),
            js_string!("replace"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(location_reload),
            js_string!("reload"),
            0,
        )
        .build();

    let name = js_string!("location");
    let val = JsValue::from(location_obj);
    window_obj.set(name.clone(), val.clone(), false, context)?;
    context.register_global_property(name, val, Attribute::all())?;
    Ok(())
}

fn current_url_string(context: &Context) -> JsResult<String> {
    with_bridge(context, |state| {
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

fn location_set_href(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(context).map(|s| s.to_std_string_escaped())
    })?;
    let current = current_url_string(context)?;
    let next = compute_next_href(&current, raw);
    with_bridge(context, |state| {
        state.last_url = Some(next);
    })?;
    Ok(JsValue::undefined())
}

fn location_assign(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    location_set_href(this, args, context)
}

fn location_replace(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    location_set_href(this, args, context)
}

fn location_reload(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn location_set_search(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(context).map(|s| s.to_std_string_escaped())
    })?;
    let current = current_url_string(context)?;
    let next = compute_next_search(&current, &raw);
    with_bridge(context, |state| {
        state.last_url = Some(next);
    })?;
    Ok(JsValue::undefined())
}

fn location_set_hash(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw = args.first().map_or(Ok(String::new()), |v| {
        v.to_string(context).map(|s| s.to_std_string_escaped())
    })?;
    let current = current_url_string(context)?;
    let next = compute_next_hash(&current, &raw);
    with_bridge(context, |state| {
        state.last_url = Some(next);
    })?;
    Ok(JsValue::undefined())
}

/// Property getter for `document.readyState`.
pub(crate) fn document_get_ready_state(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsString::from("complete").into())
}

/// Property getter for `document.baseURI`.
pub(crate) fn document_get_base_uri(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let url = current_url_string(context)?;
    Ok(JsString::from(url).into())
}

/// Property getter for `document.defaultView`.
pub(crate) fn document_get_default_view(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    Ok(context.global_object().into())
}

/// Property getter for `document.location`.
pub(crate) fn document_get_location(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let child_win = read_doc_id(this).and_then(|doc_id| {
        context.get_data::<ChildWindowStore>().and_then(|store| {
            store
                .windows
                .try_borrow()
                .ok()?
                .get(&doc_id)
                .map(|(_, w)| w.clone())
        })
    });
    if let Some(win_obj) = child_win {
        return win_obj.get(js_string!("location"), context);
    }
    context.global_object().get(js_string!("location"), context)
}

/// Register the global `DOMParser` constructor on `window` and global scope.
pub(crate) fn install_dom_parser_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let ctor = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(dom_parser_ctor),
    )
    .name(js_string!("DOMParser"))
    .length(0)
    .constructor(true)
    .build();
    let name = js_string!("DOMParser");
    window_obj.set(name.clone(), ctor.clone(), false, context)?;
    context.register_global_property(name, ctor, Attribute::all())?;
    Ok(())
}

fn dom_parser_ctor(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(dom_parser_parse_from_string),
            js_string!("parseFromString"),
            2,
        )
        .build();
    Ok(obj.into())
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
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let html = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |st| st.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "DOMParser.parseFromString")?;
    let active_doc = with_bridge(context, |st| st.active_doc)?;
    let parsed = parse_html_chunked(&html);
    let body_children = parsed
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
        .map_or_else(Vec::new, |b| b.children.clone());
    let body_handle = with_doc_dom(context, active_doc, |st| {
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
    let body_obj = make_element_object(body_handle, context);
    let doc_obj = ObjectInitializer::new(context)
        .property(
            js_string!("body"),
            body_obj,
            Attribute::READONLY | Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
        )
        .build();
    Ok(doc_obj.into())
}

#[derive(Default, boa_engine::Trace, boa_engine::Finalize, boa_engine::JsData)]
struct PostMessageQueue {
    entries: boa_gc::GcRefCell<Vec<(JsValue, String)>>,
}

/// Install the realm-scoped `window.postMessage` queue.
pub(crate) fn install_post_message_queue(context: &mut Context) {
    context.insert_data(PostMessageQueue::default());
}

fn deliver_next_post_message(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let next = {
        let Some(store) = context.get_data::<PostMessageQueue>() else {
            return Ok(JsValue::undefined());
        };
        let Ok(mut entries) = store.entries.try_borrow_mut() else {
            return Ok(JsValue::undefined());
        };
        if entries.is_empty() {
            return Ok(JsValue::undefined());
        }
        entries.remove(0)
    };
    let (data, origin) = next;
    let source: JsValue = context.global_object().into();
    let ev = ObjectInitializer::new(context)
        .property(
            js_string!("type"),
            js_string!("message"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("data"),
            data,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("origin"),
            JsString::from(origin),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("source"),
            source,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build();
    dispatch_window_event(context, "message", ev.into())?;
    Ok(JsValue::undefined())
}

/// Native `window.postMessage(data, targetOrigin)` scheduling async message delivery.
pub(crate) fn window_post_message(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let data = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let current = current_url_string(context)?;
    let origin = Url::parse(&current)
        .map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization());
    if let Some(store) = context.get_data::<PostMessageQueue>()
        && let Ok(mut entries) = store.entries.try_borrow_mut()
    {
        entries.push((data, origin));
    }
    let cb: JsObject = boa_engine::object::FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(deliver_next_post_message),
    )
    .name(js_string!("deliverPostMessage"))
    .length(0)
    .constructor(false)
    .build()
    .into();
    enqueue_microtask(context, cb)?;
    Ok(JsValue::undefined())
}

fn location_get_href(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
    let href = Url::parse(&current).map_or(current, |u| u.to_string());
    Ok(JsString::from(href).into())
}

fn location_get_protocol(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
    let protocol =
        Url::parse(&current).map_or_else(|_| String::new(), |u| format!("{}:", u.scheme()));
    Ok(JsString::from(protocol).into())
}

fn location_get_host(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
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
    Ok(JsString::from(host).into())
}

fn location_get_hostname(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
    let hostname = Url::parse(&current)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    Ok(JsString::from(hostname).into())
}

fn location_get_port(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
    let port = Url::parse(&current)
        .ok()
        .and_then(|u| u.port().map(|p| p.to_string()))
        .unwrap_or_default();
    Ok(JsString::from(port).into())
}

fn location_get_pathname(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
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
    Ok(JsString::from(pathname).into())
}

fn location_get_search(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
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
    Ok(JsString::from(search).into())
}

fn location_get_hash(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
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
    Ok(JsString::from(hash).into())
}

fn location_get_origin(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let current = current_url_string(context)?;
    let origin = Url::parse(&current)
        .map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization());
    Ok(JsString::from(origin).into())
}
