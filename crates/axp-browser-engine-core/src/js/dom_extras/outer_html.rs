//! `Element.prototype.outerHTML` getter and setter.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::ecmar_rt::{dom_exception, js_str, js_undef};
use crate::js::element::{ElementHandle, reclaim_unwrapped_subtrees, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

use super::element::serialize_node;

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
            return Ok((Vec::new(), Vec::new()));
        };
        let parent = node.parent;
        if parent == NO_NODE {
            return Ok((Vec::new(), Vec::new()));
        }
        let Some(parent_slot) = state.dom.get(parent) else {
            return Ok((Vec::new(), Vec::new()));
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
                && matches!(slot.kind, NodeKind::Element { .. })
            {
                inserted_elements.push(ElementHandle {
                    slot: new_node,
                    generation: slot.generation,
                    doc_id: handle.doc_id,
                });
            }
        }
        let iframes = if !state.child_frames.is_empty() {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &[handle.slot])
        } else {
            Vec::new()
        };
        state.dom.detach(handle.slot);
        reclaim_unwrapped_subtrees(vm, &mut state.dom, handle.doc_id, &[handle.slot]);
        state.dom_mutated = true;
        Ok((iframes, inserted_elements))
    })?;
    let (removed_iframes, inserted_elements) = match outcome {
        Ok(pair) => pair,
        Err(msg) => return Err(dom_exception("NoModificationAllowedError", msg)),
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    for elem in inserted_elements {
        upgrade_custom_elements_in_subtree(vm, elem)?;
    }
    Ok(js_undef())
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
}
