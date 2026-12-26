//! `Element.prototype.outerHTML` getter and setter.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::ecmar_rt::{arg, arg_str, dom_exception, js_null, js_str, js_undef, to_dom_string};
use crate::js::element::{ElementHandle, reclaim_unwrapped_subtrees, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

pub(super) fn serialize_node(dom: &SlabDom, idx: u32, out: &mut String, depth: usize) {
    if depth > 64 {
        return;
    }
    let Some(node) = dom.get(idx) else {
        return;
    };
    match &node.kind {
        NodeKind::Text(text) => out.push_str(text),
        NodeKind::CDataSection(text) => {
            out.push_str("<![CDATA[");
            out.push_str(text);
            out.push_str("]]>");
        }
        NodeKind::ProcessingInstruction { target, data } => {
            out.push_str("<?");
            out.push_str(target);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
        NodeKind::Element { tag, .. } => {
            out.push('<');
            out.push_str(tag);
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&v.replace('"', "&quot;"));
                out.push('"');
            }
            out.push('>');
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1));
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        _ => {}
    }
}

pub(super) fn element_get_outer_html(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let html = with_doc_dom(vm, handle.doc_id, |state| {
        let mut out = String::new();
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
        {
            serialize_node(&state.dom, handle.slot, &mut out, 0);
        }
        out
    })?;
    js_str(vm, &html)
}

pub(super) fn element_set_outer_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let html = arg_str_cow(vm, args, 0);
    check_string_limit(&html, max_bytes, "outerHTML")?;
    let is_empty = html.is_empty();
    let is_plain_text = !is_empty && !html.contains('<') && !html.contains('&');
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok((Vec::new(), Vec::new(), NO_NODE, false));
        };
        let parent = node.parent;
        if parent == NO_NODE {
            return Ok((Vec::new(), Vec::new(), NO_NODE, false));
        }
        let Some(parent_slot) = state.dom.get(parent) else {
            return Ok((Vec::new(), Vec::new(), NO_NODE, false));
        };
        if matches!(parent_slot.kind, NodeKind::Document) {
            return Err("This element has no parent node or its parent is a Document.");
        }
        let context_tag = parent_slot.tag().unwrap_or("div").to_owned();
        let new_nodes = if is_plain_text {
            vec![
                state
                    .dom
                    .alloc_slot(NodeKind::Text(html.into_owned()), Vec::new()),
            ]
        } else if !is_empty {
            state
                .dom
                .parse_html_fragment_into(NO_NODE, &context_tag, html.as_ref())
        } else {
            Vec::new()
        };
        let mut inserted_elements = Vec::new();
        for new_node in new_nodes {
            if state.dom.insert_before(parent, new_node, handle.slot)
                && let Some(slot) = state.dom.get(new_node)
                && slot.is_real_element()
            {
                inserted_elements.push(ElementHandle {
                    slot: new_node,
                    generation: slot.generation,
                    doc_id: handle.doc_id,
                });
            }
        }
        let parent_connected = crate::js::dom_bridge::is_node_connected(&state.dom, parent);
        let iframes = if !state.child_frames.is_empty() {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &[handle.slot])
        } else {
            Vec::new()
        };
        crate::js::focus_forms::notify_ranges_remove_from_current_parent(
            vm,
            &state.dom,
            handle.doc_id,
            handle.slot,
        );
        state.dom.detach(handle.slot);
        reclaim_unwrapped_subtrees(vm, &mut state.dom, handle.doc_id, &[handle.slot]);
        state.dom_mutated = true;
        Ok((iframes, inserted_elements, parent, parent_connected))
    })?;
    let (removed_iframes, inserted_elements, parent_slot, parent_connected) = match outcome {
        Ok(val) => val,
        Err(msg) => return Err(dom_exception("NoModificationAllowedError", msg)),
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    if parent_slot != NO_NODE {
        crate::js::ecmar_rt::detach_subtree_tree_group(
            vm,
            handle.doc_id,
            parent_slot,
            parent_connected,
            handle.slot,
        );
    }
    for elem in inserted_elements {
        upgrade_custom_elements_in_subtree(vm, elem)?;
    }
    Ok(js_undef())
}

pub(super) fn element_get_outer_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let text = with_doc_dom(vm, handle.doc_id, |state| state.dom.inner_text(handle.slot))?;
    js_str(vm, &text)
}

pub(super) fn element_set_outer_text(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let text = to_dom_string(vm, arg(args, 0))?;
    check_string_limit(&text, max_bytes, "outerText")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Err("This element has no parent node.");
        };
        let parent = node.parent;
        if parent == NO_NODE {
            return Err("This element has no parent node.");
        }
        let Some(parent_slot) = state.dom.get(parent) else {
            return Err("This element has no parent node.");
        };
        if matches!(parent_slot.kind, NodeKind::Document) {
            return Err("This element has a Document parent.");
        }
        let txt_slot = state.dom.alloc_slot(NodeKind::Text(text), Vec::new());
        let _ = state.dom.insert_before(parent, txt_slot, handle.slot);
        let iframes = if !state.child_frames.is_empty() {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &[handle.slot])
        } else {
            Vec::new()
        };
        crate::js::focus_forms::notify_ranges_remove_from_current_parent(
            vm,
            &state.dom,
            handle.doc_id,
            handle.slot,
        );
        state.dom.detach(handle.slot);
        reclaim_unwrapped_subtrees(vm, &mut state.dom, handle.doc_id, &[handle.slot]);
        state.dom_mutated = true;
        Ok(iframes)
    })?;
    let removed_iframes = match outcome {
        Ok(v) => v,
        Err(msg) => return Err(dom_exception("NoModificationAllowedError", msg)),
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    Ok(js_undef())
}

pub(super) fn element_get_node_value(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::Text(s)
            | NodeKind::CDataSection(s)
            | NodeKind::Comment(s)
            | NodeKind::ProcessingInstruction { data: s, .. } => Some(s.clone()),
            _ => None,
        }
    })?;
    match val {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

pub(super) fn element_set_node_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let val = arg_str(vm, args, 0);
    check_string_limit(&val, max_bytes, "nodeValue")?;
    let new_len = val.encode_utf16().count();
    let old_len = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(s)
                | NodeKind::CDataSection(s)
                | NodeKind::Comment(s)
                | NodeKind::ProcessingInstruction { data: s, .. } => {
                    let prev = s.encode_utf16().count();
                    *s = val;
                    state.dom_mutated = true;
                    return Some(prev);
                }
                _ => {}
            }
        }
        None
    })?;
    if let Some(old_count) = old_len {
        crate::js::focus_forms::notify_ranges_replace_data(
            vm,
            handle.doc_id,
            handle.slot,
            0,
            old_count,
            new_len,
        );
    }
    Ok(js_undef())
}

pub(super) fn element_is_hidden_or_detached(vm: &Vm, handle: &ElementHandle) -> bool {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return true;
        };
        if node.parent == NO_NODE && !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
            return true;
        }
        node.attr("style").is_some_and(|style| {
            style.split(';').any(|decl| {
                decl.split_once(':').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("display")
                        && v.trim().eq_ignore_ascii_case("none")
                })
            })
        })
    })
    .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn outer_html_reads_and_replaces_element_in_place() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="host"><span id="old">old</span></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var old = document.getElementById("old");
                var before = old.outerHTML;
                old.outerHTML = '<div id="notice">Mobile statement editing <button id="dismiss">dismiss</button></div>';
                var host = document.getElementById("host");
                var stillOld = document.getElementById("old");
                var btn = document.getElementById("dismiss");
                document.getElementById("out").textContent =
                    before + "|" + (stillOld === null) + "|" + (btn !== null) + "|" + host.textContent;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval outerHTML");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            r#"<span id="old">old</span>|true|true|Mobile statement editing dismiss"#
        );
    }

    #[test]
    fn outer_html_handles_plain_text_empty_and_detached_element() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="a"><b id="x">hi</b></div><div id="b"><i id="y">bye</i></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                document.getElementById("x").outerHTML = "plain";
                document.getElementById("y").outerHTML = "";
                var detached = document.createElement("p");
                detached.outerHTML = "<span>ignored</span>";
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval outerHTML edge cases");
        let a_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("a"))
            .expect("a div");
        let b_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("b"))
            .expect("b div");
        assert_eq!(dom.text_content(a_slot.slot_index), "plain");
        assert_eq!(dom.text_content(b_slot.slot_index), "");
    }

    #[test]
    fn outer_text_gets_inner_text_and_replaces_element_in_parent() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="host">before <span id="mid">abc</span> after</div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var mid = document.getElementById("mid");
                var got = mid.outerText;
                mid.outerText = "XYZ";
                var host = document.getElementById("host");
                var stillMid = document.getElementById("mid");
                document.getElementById("out").textContent =
                    got + "|" + (stillMid === null) + "|" + host.textContent;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval outerText");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "abc|true|before XYZ after"
        );
    }
}
