//! Window and Document extras (`matchMedia`, `getComputedStyle`, viewport metrics,
//! `screen`, `console` methods, `documentElement`, and `createElementNS`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::dom_bridge::{check_string_limit, find_body_slot_fast, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_accessor, define_method, define_readonly_prop, get_prop, js_null,
    js_num, js_undef, range_error, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object, reclaim_unwrapped_subtrees};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::computed_style::window_get_computed_style;
pub(super) use super::media_query::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH};
use super::media_query::{
    active_viewport_size, ensure_mql_store, sync_active_viewport_globals, window_match_media,
};

/// Register `matchMedia`, `getComputedStyle`, viewport metrics, and `screen` on `window`.
pub(crate) fn install_window_extras(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    ensure_mql_store(vm);
    define_method(vm, window, "matchMedia", Box::new(window_match_media))?;
    define_method(
        vm,
        window,
        "getComputedStyle",
        Box::new(window_get_computed_style),
    )?;
    vm.register_host_fn(
        "matchMedia",
        Box::new(|vm, args| window_match_media(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "getComputedStyle",
        Box::new(|vm, args| window_get_computed_style(vm, js_undef(), args)),
    )?;
    for name in ["scrollTo", "scroll"] {
        define_method(vm, window, name, Box::new(window_scroll_to))?;
        vm.register_host_fn(
            name,
            Box::new(|vm, args| window_scroll_to(vm, js_undef(), args)),
        )?;
    }
    define_method(vm, window, "scrollBy", Box::new(window_scroll_by))?;
    vm.register_host_fn(
        "scrollBy",
        Box::new(|vm, args| window_scroll_by(vm, js_undef(), args)),
    )?;
    for (name, getter) in [
        (
            "scrollX",
            (|vm, _, _| Ok(js_num(f64::from(current_scroll_pos(vm).0))))
                as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("pageXOffset", |vm, _, _| {
            Ok(js_num(f64::from(current_scroll_pos(vm).0)))
        }),
        ("scrollY", |vm, _, _| {
            Ok(js_num(f64::from(current_scroll_pos(vm).1)))
        }),
        ("pageYOffset", |vm, _, _| {
            Ok(js_num(f64::from(current_scroll_pos(vm).1)))
        }),
    ] {
        define_accessor(vm, window, name, Some(Box::new(getter)), None)?;
    }

    let w = js_num(DEFAULT_VIEWPORT_WIDTH);
    let h = js_num(DEFAULT_VIEWPORT_HEIGHT);
    for (name, getter) in [
        (
            "innerWidth",
            (|vm, _, _| Ok(js_num(active_viewport_size(vm).0)))
                as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("innerHeight", |vm, _, _| {
            Ok(js_num(active_viewport_size(vm).1))
        }),
        ("outerWidth", |vm, _, _| {
            Ok(js_num(active_viewport_size(vm).0))
        }),
        ("outerHeight", |vm, _, _| {
            Ok(js_num(active_viewport_size(vm).1))
        }),
    ] {
        define_accessor(vm, window, name, Some(Box::new(getter)), None)?;
    }
    let (sx, sy) = current_scroll_pos(vm);
    sync_scroll_globals(vm, sx, sy);
    sync_active_viewport_globals(vm);
    let dpr = get_prop(vm, window, "devicePixelRatio")
        .ok()
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| js_num(1.0));
    set_prop(vm, window, "devicePixelRatio", dpr)?;
    if vm
        .get_global("devicePixelRatio")
        .is_none_or(|v| v.is_undefined())
    {
        vm.set_global("devicePixelRatio", dpr);
    }

    if let Ok(existing) = get_prop(vm, window, "screen")
        && !existing.is_undefined()
    {
        if vm.get_global("screen").is_none_or(|v| v.is_undefined()) {
            vm.set_global("screen", existing);
        }
    } else {
        let screen = alloc_object(vm)?;
        define_readonly_prop(vm, screen, "width", w)?;
        define_readonly_prop(vm, screen, "height", h)?;
        define_readonly_prop(vm, screen, "availWidth", w)?;
        define_readonly_prop(vm, screen, "availHeight", h)?;
        define_readonly_prop(vm, screen, "colorDepth", js_num(24.0))?;
        define_readonly_prop(vm, screen, "pixelDepth", js_num(24.0))?;
        let screen_val = JsValue::from_handle(screen);
        set_prop(vm, window, "screen", screen_val)?;
        vm.set_global("screen", screen_val);
    }
    Ok(())
}

/// Attach `error`, `warn`, `info`, `debug`, and `assert` onto `console_obj`.
pub(crate) fn install_console_extras(vm: &mut Vm, console_obj: Handle) -> EcmaResult<()> {
    define_method(vm, console_obj, "error", Box::new(console_error))?;
    define_method(vm, console_obj, "warn", Box::new(console_warn))?;
    for name in ["info", "debug"] {
        define_method(vm, console_obj, name, Box::new(console_noop))?;
    }
    define_method(vm, console_obj, "assert", Box::new(console_assert))?;
    Ok(())
}

fn console_error(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "error", args)
}

fn console_warn(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "warn", args)
}

pub(crate) fn format_console_arg(vm: &mut Vm, val: JsValue) -> String {
    if let Some(h) = val.as_handle()
        && let Ok(msg) = crate::js::ecmar_rt::get_prop(vm, h, "message")
        && !msg.is_nullish()
    {
        let name = crate::js::ecmar_rt::get_prop(vm, h, "name")
            .ok()
            .filter(|v| !v.is_nullish())
            .map_or_else(|| "Error".to_owned(), |v| vm.format_value(v));
        let stack = crate::js::ecmar_rt::get_prop(vm, h, "stack")
            .ok()
            .filter(|v| !v.is_nullish())
            .map(|v| vm.format_value(v));
        let mut out = format!("{name}: {}", vm.format_value(msg));
        if let Some(st) = stack {
            out.push_str(" | ");
            out.push_str(&st);
        }
        return out;
    }
    vm.format_value(val)
}

fn record_console_entry(vm: &mut Vm, level: &str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_string_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut parts = Vec::with_capacity(args.len());
    let mut total_bytes = level.len().saturating_add(3);
    for arg in args {
        let part = format_console_arg(vm, *arg);
        total_bytes = total_bytes.saturating_add(part.len()).saturating_add(1);
        if total_bytes > max_string_bytes {
            break;
        }
        parts.push(part);
    }
    let line = format!("[{level}] {}", parts.join(" "));
    if std::env::var_os("AXP_TRACE_CONSOLE").is_some() {
        eprintln!("[AXP_CONSOLE] {line}");
    }
    with_bridge(vm, |state| {
        if level == "error" && state.console_errors.len() < state.limits.max_console_logs {
            state.console_errors.push((state.active_doc, line.clone()));
        }
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(js_undef())
}

const MAX_SCROLL_COORD: f32 = 1_000_000.0;

pub(crate) fn sync_scroll_globals(vm: &mut Vm, x: f32, y: f32) {
    let xv = js_num(f64::from(x));
    let yv = js_num(f64::from(y));
    vm.set_global("scrollX", xv);
    vm.set_global("pageXOffset", xv);
    vm.set_global("scrollY", yv);
    vm.set_global("pageYOffset", yv);
}

fn current_scroll_pos(vm: &Vm) -> (f32, f32) {
    with_bridge(vm, |state| state.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0))
}

fn read_scroll_args(vm: &mut Vm, args: &[JsValue]) -> (f32, f32) {
    let clamp = |raw: f64| {
        if raw.is_finite() { raw as f32 } else { 0.0 }
    };
    if let Some(obj) = args.first().copied().and_then(|v| v.as_handle())
        && matches!(obj.kind(), ecmar::HeapKind::Object | ecmar::HeapKind::Proxy)
    {
        let left = get_prop(vm, obj, "left")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(0.0, |v| vm.to_number(v));
        let top = get_prop(vm, obj, "top")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(0.0, |v| vm.to_number(v));
        return (clamp(left), clamp(top));
    }
    let x = args.first().copied().map_or(0.0, |v| vm.to_number(v));
    let y = args.get(1).copied().map_or(0.0, |v| vm.to_number(v));
    (clamp(x), clamp(y))
}

fn window_scroll_to(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (x, y) = read_scroll_args(vm, args);
    let clamped = (
        x.clamp(0.0, MAX_SCROLL_COORD),
        y.clamp(0.0, MAX_SCROLL_COORD),
    );
    with_bridge(vm, |state| state.scroll_to = Some(clamped))?;
    sync_scroll_globals(vm, clamped.0, clamped.1);
    Ok(js_undef())
}

fn window_scroll_by(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (dx, dy) = read_scroll_args(vm, args);
    let next = with_bridge(vm, |state| {
        let (cx, cy) = state.scroll_to.unwrap_or((0.0, 0.0));
        let next = (
            (cx + dx).clamp(0.0, MAX_SCROLL_COORD),
            (cy + dy).clamp(0.0, MAX_SCROLL_COORD),
        );
        state.scroll_to = Some(next);
        next
    })?;
    sync_scroll_globals(vm, next.0, next.1);
    Ok(js_undef())
}

fn console_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn console_assert(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Property getter for `document.documentElement`.
pub(crate) fn document_get_document_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handle = with_doc_dom(vm, doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let doc = state.dom.get(doc_slot)?;
        for &child in &doc.children {
            let node = state.dom.get(child)?;
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id,
                });
            }
        }
        doc.children.iter().find_map(|&child| {
            let node = state.dom.get(child)?;
            matches!(
                &node.kind,
                NodeKind::Element { tag } if tag != "#doctype" && tag != "#fragment"
            )
            .then_some(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            })
        })
    })?;
    match handle {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Return `true` when `name` is a valid element local name for `Document.createElement`.
///
/// Matches the WHATWG DOM valid element local name rule: non-empty, starting with an
/// ASCII letter, `:`, `_`, or non-ASCII scalar, and containing no ASCII whitespace,
/// NUL, `/`, or `>`.
#[must_use]
pub(crate) fn is_valid_element_local_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let valid_start =
        first.is_ascii_alphabetic() || first == ':' || first == '_' || first >= '\u{80}';
    if !valid_start {
        return false;
    }
    chars.all(|c| !matches!(c, '\0' | '\t' | '\n' | '\x0C' | '\r' | ' ' | '/' | '>'))
}

/// Return `true` when `name` is a valid XML 1.0 Name for `createElementNS`/XML APIs.
#[must_use]
pub(crate) fn is_valid_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let valid_start = first.is_ascii_alphabetic()
        || first == '_'
        || first == ':'
        || (first >= '\u{C0}' && !matches!(first, '\u{D7}' | '\u{F7}'));
    if !valid_start {
        return false;
    }
    chars.all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '-' | '_' | '.' | ':')
            || (c >= '\u{B7}' && !matches!(c, '\u{D7}' | '\u{F7}'))
    })
}

/// Return `true` when `this` has one or more child nodes.
pub(crate) fn node_has_child_nodes(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let has = crate::js::element::with_live_node(vm, this, |_, _, n| !n.children.is_empty())?;
    Ok(crate::js::ecmar_rt::js_bool(has))
}

/// Implementation of `document.createElementNS(namespace, qualifiedName)`.
pub(crate) fn document_create_element_ns(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let ns_uri = match args.first().copied() {
        Some(v) if !v.is_nullish() => {
            let s = vm.format_value(v);
            check_string_limit(&s, max_bytes, "namespaceURI")?;
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    };
    let raw_tag = arg_str(vm, args, 1);
    check_string_limit(&raw_tag, max_bytes, "tagName")?;
    if raw_tag.is_empty() || !is_valid_xml_name(&raw_tag) {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid qualifiedName",
        ));
    }
    if raw_tag.starts_with(':') || raw_tag.ends_with(':') || raw_tag.matches(':').count() > 1 {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "NamespaceError",
            "invalid QName",
        ));
    }
    let (prefix, local_name) = match raw_tag.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, raw_tag.as_str()),
    };
    if prefix.is_some() && ns_uri.is_none() {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "NamespaceError",
            "prefix requires a non-null namespaceURI",
        ));
    }
    let stored_tag = if prefix.is_some() {
        raw_tag.clone()
    } else {
        local_name.to_ascii_lowercase()
    };
    let is_attr = args
        .get(2)
        .and_then(|v| v.as_handle())
        .and_then(|o| vm.get_property(JsValue::from_handle(o), "is").ok())
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| vm.format_value(v));
    let handle = with_doc_dom(vm, doc_id, |state| {
        let attrs = is_attr
            .clone()
            .map(|v| vec![("is".to_owned(), v)])
            .unwrap_or_default();
        let slot = state
            .dom
            .alloc_slot(NodeKind::Element { tag: stored_tag }, attrs);
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state
            .element_namespaces
            .insert((doc_id, slot, generation), ns_uri);
        state.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let obj = make_element_object(handle.clone(), vm)?;
    if is_attr.is_some() {
        crate::js::dom_constructors::try_upgrade_custom_element(vm, handle)?;
    }
    let local_val = crate::js::ecmar_rt::js_str(vm, local_name)?;
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, obj, "localName", local_val);
    let prefix_val = match prefix {
        Some(p) => crate::js::ecmar_rt::js_str(vm, p)?,
        None => js_null(),
    };
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, obj, "prefix", prefix_val);
    Ok(JsValue::from_handle(obj))
}

fn ensure_write_target(dom: &mut SlabDom) -> (u32, bool) {
    if let Some(body) = find_body_slot_fast(dom) {
        return (body, false);
    }
    let doc_slot = dom.document_slot();
    let html_slot = dom.get(doc_slot).and_then(|doc| {
        doc.children.iter().copied().find(|&c| {
            dom.get(c)
                .and_then(|n| n.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("html"))
        })
    });
    if let Some(html) = html_slot {
        let body = dom.alloc_slot(
            NodeKind::Element {
                tag: "body".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(html, body);
        return (body, true);
    }
    (doc_slot, false)
}

fn document_write_impl(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    append_newline: bool,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (max_bytes, at_limit) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.created_elements >= state.limits.max_created_elements,
        )
    })?;
    let mut html = String::new();
    for &arg_val in args {
        let part = vm.format_value(arg_val);
        if html.len().saturating_add(part.len()) > max_bytes {
            return Err(range_error(&format!(
                "document.write exceeded maximum length of {max_bytes} bytes"
            )));
        }
        html.push_str(&part);
    }
    if append_newline {
        if html.len().saturating_add(1) > max_bytes {
            return Err(range_error(&format!(
                "document.write exceeded maximum length of {max_bytes} bytes"
            )));
        }
        html.push('\n');
    }
    if html.is_empty() {
        return Ok(js_undef());
    }
    if at_limit {
        return Err(range_error("document.write limit exceeded"));
    }
    let is_plain_text = !html.contains('<') && !html.contains('&');
    with_doc_dom(vm, doc_id, |state| {
        let (target_slot, created_body) = ensure_write_target(&mut state.dom);
        if created_body {
            state.created_elements = state.created_elements.saturating_add(1);
        }
        if is_plain_text {
            let txt = state.dom.alloc_slot(NodeKind::Text(html), Vec::new());
            state.dom.append_child(target_slot, txt);
            state.created_elements = state.created_elements.saturating_add(1);
        } else {
            let nodes = state
                .dom
                .parse_html_fragment_into(target_slot, "body", &html);
            state.created_elements = state.created_elements.saturating_add(nodes.len());
            if doc_id.is_none() {
                let mut stack = nodes;
                let mut visited = 0usize;
                while let Some(idx) = stack.pop() {
                    if visited >= 4_096 {
                        break;
                    }
                    let Some(slot) = state.dom.get(idx) else {
                        continue;
                    };
                    visited = visited.saturating_add(1);
                    if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
                        if slot.attr("src").is_some_and(|s| !s.trim().is_empty())
                            && slot.attr("async").is_none()
                            && slot.attr("defer").is_none()
                        {
                            state
                                .written_script_slots
                                .push((slot.slot_index, slot.generation));
                        }
                        continue;
                    }
                    for &child in slot.children.iter().rev() {
                        stack.push(child);
                    }
                }
            }
        }
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

/// Implementation of `document.write(...args)`.
pub(crate) fn document_write(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    document_write_impl(vm, this, args, false)
}

/// Implementation of `document.writeln(...args)`.
pub(crate) fn document_writeln(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    document_write_impl(vm, this, args, true)
}

/// Implementation of `document.open()`.
pub(crate) fn document_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let removed_iframes = with_doc_dom(vm, doc_id, |state| {
        let target = find_body_slot_fast(&state.dom).unwrap_or_else(|| state.dom.document_slot());
        let existing_children = state.dom.clear_children(target);
        let iframes = if !state.child_frames.is_empty() && !existing_children.is_empty() {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &existing_children)
        } else {
            Vec::new()
        };
        if !existing_children.is_empty() {
            reclaim_unwrapped_subtrees(vm, &mut state.dom, doc_id, &existing_children);
        }
        state.dom_mutated = true;
        iframes
    })?;
    if !removed_iframes.is_empty() {
        crate::js::iframe_globals::cleanup_removed_iframes(vm, doc_id, &removed_iframes);
    }
    Ok(this)
}

/// Implementation of `document.close()`.
pub(crate) fn document_close(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Native `document.elementFromPoint(x, y)`.
pub(crate) fn document_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_doc_dom(vm, doc_id, |state| {
        state
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
            .map(|s| crate::js::element::ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id,
            })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(
            crate::js::element::make_element_object(h, vm)?,
        )),
        None => Ok(crate::js::ecmar_rt::js_null()),
    }
}

/// Native `document.title` getter.
pub(crate) fn document_get_title(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let title = crate::js::iframe::with_target_dom(vm, doc_id, |dom, _, _| {
        crate::js::dom_bridge::find_title_slot_fast(dom)
            .map_or_else(String::new, |s| dom.text_content(s))
    })?;
    crate::js::ecmar_rt::js_str(vm, &title)
}

/// Native `document.title` setter.
pub(crate) fn document_set_title(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let title = crate::js::ecmar_rt::arg_str(vm, args, 0);
    let max_string_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&title, max_string_bytes, "document.title")?;
    crate::js::iframe::with_target_dom_mut(vm, doc_id, |dom, mutated, _, _| {
        let title_handle = crate::js::dom_bridge::find_title_slot_fast(dom)
            .and_then(|slot| crate::js::web_apis::slot_to_handle(dom, slot, doc_id));
        if let Some(handle) = title_handle
            && crate::js::element::set_text_content(dom, handle, title)
        {
            *mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn document_write_writeln_open_close_on_main_and_created_documents() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><p id="old">old</p></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var opened = document.open() === document;
                var afterOpen = document.getElementById("old") === null;
                document.write('<div id="w">hello</div>');
                document.writeln('<span>line</span>');
                var closed = document.close() === undefined;
                var mainW = document.getElementById("w").textContent;
                var mainSpan = document.getElementsByTagName("span")[0].textContent;
                var mainHasNl = document.body.lastChild.nodeValue === "\n";

                var sub = document.implementation.createHTMLDocument("Sub");
                var subOpened = sub.open() === sub;
                sub.write('<div id="w">sub-hello</div>');
                sub.writeln('<span>sub-line</span>');
                var subClosed = sub.close() === undefined;
                var subW = sub.getElementById("w").textContent;
                var subSpan = sub.getElementsByTagName("span")[0].textContent;
                var subHasNl = sub.body.lastChild.nodeValue === "\n";

                console.log([
                    opened, afterOpen, closed, mainW, mainSpan, mainHasNl,
                    subOpened, subClosed, subW, subSpan, subHasNl
                ].join("|"));
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval document.write suite");
        assert_eq!(
            logs.console_logs,
            vec!["true|true|true|hello|line|true|true|true|sub-hello|sub-line|true"]
        );
        assert!(logs.dom_mutated);
    }

    #[test]
    fn scroll_x_scroll_y_and_scroll_into_view_update_scroll_position() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <div style="height: 300px">spacer</div>
                <div id="target" style="height: 50px">target</div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var init = [scrollX, scrollY, pageXOffset, pageYOffset].join(",");
                window.scrollTo(10, 20);
                var afterTo = [scrollX, scrollY, pageXOffset, pageYOffset].join(",");
                window.scrollBy(5, 15);
                var afterBy = [scrollX, scrollY].join(",");
                document.getElementById("target").scrollIntoView();
                var afterView = scrollY > 0;
                console.log(init + "|" + afterTo + "|" + afterBy + "|" + afterView);
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval scrollX/scrollY/scrollIntoView");
        assert_eq!(logs.console_logs, vec!["0,0,0,0|10,20,10,20|15,35|true"]);
    }

    #[test]
    fn device_pixel_ratio_is_exposed_as_bare_global_and_on_window() {
        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                "console.log(typeof devicePixelRatio, devicePixelRatio, window.devicePixelRatio === devicePixelRatio);",
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval devicePixelRatio");
        assert_eq!(logs.console_logs, vec!["number 1 true"]);
    }
}
