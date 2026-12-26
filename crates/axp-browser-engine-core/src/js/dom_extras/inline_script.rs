//! Dynamic inline `<script>` execution and shadow `<slot>` change notifications.

use std::collections::HashSet;

use ecmar::Vm;

use crate::dom::{NO_NODE, SlabDom};
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::with_child_frame_globals;

#[derive(Default)]
struct ExecutedInlineScripts(HashSet<(Option<u32>, u32, u32)>);

/// Drop executed inline-script tracking entries belonging to removed child iframe `doc_id`.
pub(crate) fn evict_doc_inline_scripts(vm: &mut Vm, doc_id: u32) {
    if let Some(set) = get_vm_data_mut::<ExecutedInlineScripts>(vm) {
        set.0.retain(|(d, _, _)| *d != Some(doc_id));
    }
}

fn is_slot_node_connected(dom: &SlabDom, slot: u32) -> bool {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    for _ in 0..512 {
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.parent == NO_NODE {
            if let Some(host) = node.shadow_host {
                cur = host;
                continue;
            }
            return false;
        }
        cur = node.parent;
    }
    false
}

/// Evaluate an inline `<script>` element (classic or `type="module"`) if it has no `src`,
/// non-empty text, is connected to a document, and has not already executed.
pub(crate) fn maybe_exec_inline_script(vm: &mut Vm, handle: &ElementHandle) {
    let info = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            return None;
        }
        if node.attr("src").is_some_and(|s| !s.trim().is_empty()) {
            return None;
        }
        if !is_slot_node_connected(&state.dom, handle.slot) {
            return None;
        }
        let ty = node
            .attr("type")
            .map(|t| t.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let is_module = ty == "module";
        let is_classic = ty.is_empty() || ty.contains("javascript") || ty == "text/ecmascript";
        if !is_module && !is_classic {
            return None;
        }
        let text = state.dom.text_content(handle.slot);
        if text.trim().is_empty() {
            return None;
        }
        Some((text, is_module))
    });
    let Ok(Some((source, is_module))) = info else {
        return;
    };
    let key = (handle.doc_id, handle.slot, handle.generation);
    if get_vm_data::<ExecutedInlineScripts>(vm).is_some_and(|s| s.0.contains(&key)) {
        return;
    }
    if let Some(s) = get_vm_data_mut::<ExecutedInlineScripts>(vm) {
        s.0.insert(key);
    } else {
        let mut set = ExecutedInlineScripts::default();
        set.0.insert(key);
        set_vm_data(vm, set);
    }
    let prev_script = if is_module {
        None
    } else {
        crate::js::dom_bridge::with_bridge(vm, |state| {
            let prev = state.current_script;
            state.current_script = Some((handle.doc_id, handle.slot, handle.generation));
            prev
        })
        .ok()
    };
    let _ = with_child_frame_globals(vm, handle.doc_id, |vm| {
        if is_module {
            let entry_url = match handle.doc_id {
                Some(doc_id) => format!(
                    "axp-frame://{doc_id}/inline-module-{}-{}.js",
                    handle.slot, handle.generation
                ),
                None => format!("inline://module-{}-{}.js", handle.slot, handle.generation),
            };
            let res = vm.start_module(&entry_url, &source).map(|_| ());
            let _ = vm.drain_microtasks();
            res
        } else {
            vm.eval_source(&source).map(|_| ())
        }
    });
    if let Some(prev) = prev_script {
        let _ = crate::js::dom_bridge::with_bridge(vm, |state| {
            state.current_script = prev;
        });
    }
}

/// Dispatch `"slotchange"` on any `<slot>` elements inside `parent`'s shadow root.
pub(crate) fn notify_slotchange(vm: &mut Vm, parent: &ElementHandle) {
    let slot_handles = with_doc_dom(vm, parent.doc_id, |state| {
        let Some(sr_slot) = state
            .dom
            .get_checked(parent.slot, parent.generation)
            .and_then(|n| n.shadow_root)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![sr_slot];
        let mut visited = 0usize;
        while let Some(idx) = stack.pop() {
            if visited >= 4_096 {
                break;
            }
            visited += 1;
            let Some(node) = state.dom.get(idx) else {
                continue;
            };
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("slot")) {
                out.push(ElementHandle {
                    slot: idx,
                    generation: node.generation,
                    doc_id: parent.doc_id,
                });
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        out
    });
    let Ok(slots) = slot_handles else {
        return;
    };
    for slot_handle in slots {
        let _ = dispatch_event_on_handle(slot_handle, "slotchange", vm);
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn dynamic_inline_script_sets_and_restores_current_script() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var s = document.createElement("script");
                s.mark = "scr";
                s.textContent = "window.A = 1; window.B = document.currentScript === window.SS; window.M = document.currentScript && document.currentScript.mark;";
                window.SS = s;
                document.body.appendChild(s);
                var afterNormal = document.currentScript === null;

                var s2 = document.createElement("script");
                s2.textContent = "window.S2_OK = document.currentScript === window.S2; window.S2.remove(); throw new Error('boom');";
                window.S2 = s2;
                document.body.appendChild(s2);
                var afterThrow = document.currentScript === null;

                document.getElementById("out").textContent =
                    [window.A, window.B, window.M, afterNormal, window.S2_OK, afterThrow].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval dynamic inline script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "1|true|scr|true|true|true"
        );
    }
}
