//! `NodeIterator` DOM API (`document.createNodeIterator`).

use std::any::Any;
use std::cell::{Cell, RefCell};

use ecmar::{EcmaResult, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::node_handle_to_js;
use crate::js::ecmar_rt::{
    alloc_object, arg, define_accessor, define_method, define_readonly_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, type_error,
};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::iframe::with_doc_dom;

use super::dom_tools::{
    FILTER_ACCEPT, MAX_ANCESTOR_HOPS, MAX_WALKER_STEPS, SHOW_ALL, read_node_or_doc_handle,
    walker_accepts,
};

const MAX_SERIALIZE_DEPTH: usize = 128;
const MAX_SERIALIZE_NODES: usize = 16_384;

struct NodeIteratorState {
    root: ElementHandle,
    reference: RefCell<ElementHandle>,
    pointer_before: Cell<bool>,
    what_to_show: u32,
    filter: JsValue,
}

impl HostData for NodeIteratorState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.filter);
    }
}

fn read_iter_meta(
    vm: &Vm,
    this: JsValue,
) -> EcmaResult<(ElementHandle, ElementHandle, bool, u32, JsValue)> {
    let st = get_this_data::<NodeIteratorState>(vm, this)
        .ok_or_else(|| type_error("invalid NodeIterator handle"))?;
    Ok((
        st.root.clone(),
        st.reference.borrow().clone(),
        st.pointer_before.get(),
        st.what_to_show,
        st.filter,
    ))
}

fn set_iter_pos(vm: &Vm, this: JsValue, node: ElementHandle, before: bool) -> EcmaResult<()> {
    let st = get_this_data::<NodeIteratorState>(vm, this)
        .ok_or_else(|| type_error("invalid NodeIterator handle"))?;
    *st.reference.borrow_mut() = node;
    st.pointer_before.set(before);
    Ok(())
}

fn iter_get_reference(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, reference, _, _, _) = read_iter_meta(vm, this)?;
    node_handle_to_js(vm, reference)
}

fn iter_get_pointer_before(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, _, before, _, _) = read_iter_meta(vm, this)?;
    Ok(js_bool(before))
}

fn iter_next_in_tree(
    vm: &Vm,
    node: &ElementHandle,
    root: &ElementHandle,
) -> EcmaResult<Option<ElementHandle>> {
    if let Some(first) = with_doc_dom(vm, node.doc_id, |state| {
        let c = state.dom.get(node.slot)?.children.first().copied()?;
        let g = state.dom.get(c)?.generation;
        Some(ElementHandle {
            slot: c,
            generation: g,
            doc_id: node.doc_id,
        })
    })? {
        return Ok(Some(first));
    }
    let mut cursor = node.clone();
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cursor == *root {
            return Ok(None);
        }
        let step = with_doc_dom(vm, cursor.doc_id, |state| {
            let parent = state.dom.get(cursor.slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pslot = state.dom.get(parent)?;
            let pos = pslot.children.iter().position(|&c| c == cursor.slot)?;
            if let Some(&sib) = pslot.children.get(pos + 1) {
                let g = state.dom.get(sib)?.generation;
                return Some((
                    true,
                    ElementHandle {
                        slot: sib,
                        generation: g,
                        doc_id: cursor.doc_id,
                    },
                ));
            }
            Some((
                false,
                ElementHandle {
                    slot: parent,
                    generation: pslot.generation,
                    doc_id: cursor.doc_id,
                },
            ))
        })?;
        match step {
            Some((true, sib)) => return Ok(Some(sib)),
            Some((false, parent)) => cursor = parent,
            None => return Ok(None),
        }
    }
    Ok(None)
}

fn iter_prev_in_tree(
    vm: &Vm,
    node: &ElementHandle,
    root: &ElementHandle,
) -> EcmaResult<Option<ElementHandle>> {
    if *node == *root {
        return Ok(None);
    }
    with_doc_dom(vm, node.doc_id, |state| {
        let parent = state.dom.get(node.slot)?.parent;
        if parent == NO_NODE {
            return None;
        }
        let pslot = state.dom.get(parent)?;
        let pos = pslot.children.iter().position(|&c| c == node.slot)?;
        if pos == 0 {
            return Some(ElementHandle {
                slot: parent,
                generation: pslot.generation,
                doc_id: node.doc_id,
            });
        }
        let mut cur = pslot.children[pos - 1];
        for _ in 0..MAX_ANCESTOR_HOPS {
            match state.dom.get(cur)?.children.last().copied() {
                Some(c) => cur = c,
                None => break,
            }
        }
        let g = state.dom.get(cur)?.generation;
        Some(ElementHandle {
            slot: cur,
            generation: g,
            doc_id: node.doc_id,
        })
    })
}

fn iter_traverse(vm: &mut Vm, this: JsValue, forward: bool) -> EcmaResult<JsValue> {
    let (root, mut node, mut before_node, what_to_show, filter) = read_iter_meta(vm, this)?;
    for _ in 0..MAX_WALKER_STEPS {
        if forward {
            if !before_node {
                let Some(next) = iter_next_in_tree(vm, &node, &root)? else {
                    return Ok(js_null());
                };
                node = next;
            } else {
                before_node = false;
            }
        } else if before_node {
            let Some(prev) = iter_prev_in_tree(vm, &node, &root)? else {
                return Ok(js_null());
            };
            node = prev;
        } else {
            before_node = true;
        }
        let result = walker_accepts(vm, what_to_show, filter, &node)?;
        if result == FILTER_ACCEPT {
            set_iter_pos(vm, this, node.clone(), !forward)?;
            return node_handle_to_js(vm, node);
        }
    }
    Ok(js_null())
}

fn iter_next_node(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    iter_traverse(vm, this, true)
}

fn iter_previous_node(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    iter_traverse(vm, this, false)
}

fn iter_detach(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Native `document.createNodeIterator(root, whatToShow?, filter?)`.
pub(crate) fn document_create_node_iterator(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let root_val = arg(args, 0);
    let root_handle = read_node_or_doc_handle(vm, root_val)
        .ok_or_else(|| type_error("createNodeIterator requires a DOM node"))?;
    let what_to_show = args
        .get(1)
        .copied()
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite())
        .map_or(SHOW_ALL, |n| n as u32);
    let raw_filter = arg(args, 2);
    let filter = if raw_filter.is_nullish() {
        js_null()
    } else {
        raw_filter
    };
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        NodeIteratorState {
            root: root_handle.clone(),
            reference: RefCell::new(root_handle),
            pointer_before: Cell::new(true),
            what_to_show,
            filter,
        },
    )?;
    define_readonly_prop(vm, obj, "root", root_val)?;
    define_readonly_prop(vm, obj, "whatToShow", js_num(f64::from(what_to_show)))?;
    define_readonly_prop(vm, obj, "filter", filter)?;
    define_accessor(
        vm,
        obj,
        "referenceNode",
        Some(Box::new(iter_get_reference)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "pointerBeforeReferenceNode",
        Some(Box::new(iter_get_pointer_before)),
        None,
    )?;
    define_method(vm, obj, "nextNode", Box::new(iter_next_node))?;
    define_method(vm, obj, "previousNode", Box::new(iter_previous_node))?;
    define_method(vm, obj, "detach", Box::new(iter_detach))?;
    Ok(JsValue::from_handle(obj))
}

fn escape_xml(input: &str, attr: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn serialize_node(dom: &SlabDom, slot: u32, out: &mut String, depth: usize, visited: &mut usize) {
    if depth > MAX_SERIALIZE_DEPTH || *visited >= MAX_SERIALIZE_NODES {
        return;
    }
    let Some(node) = dom.get(slot) else {
        return;
    };
    *visited = visited.saturating_add(1);
    match &node.kind {
        NodeKind::Text(t) => out.push_str(&escape_xml(t, false)),
        NodeKind::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
            out.push_str("-->");
        }
        NodeKind::Document | NodeKind::ShadowRoot(_) => {
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1), visited);
            }
        }
        NodeKind::Element { tag } if tag == "#fragment" => {
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1), visited);
            }
        }
        NodeKind::Element { tag } => {
            out.push('<');
            out.push_str(tag);
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&escape_xml(v, true));
                out.push('"');
            }
            if node.children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for &child in &node.children {
                    serialize_node(dom, child, out, depth.saturating_add(1), visited);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }
}

fn xml_serialize_to_string(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("serializeToString requires a DOM node"))?;
    let serialized = with_doc_dom(vm, handle.doc_id, |state| {
        let mut out = String::new();
        let mut visited = 0usize;
        serialize_node(&state.dom, handle.slot, &mut out, 0, &mut visited);
        out
    })?;
    js_str(vm, &serialized)
}

pub(super) fn xml_serializer_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_method(
        vm,
        obj,
        "serializeToString",
        Box::new(xml_serialize_to_string),
    )?;
    Ok(JsValue::from_handle(obj))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn eval_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn node_iterator_and_tree_walker_previous_node() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="r"><p id="p1"><span id="s1">a</span></p><b id="b1">c</b></div><div id="out"></div></body></html>"#,
            r#"
            var r = document.getElementById("r");
            var fnIter = document.createNodeIterator(r, NodeFilter.SHOW_ELEMENT, function(n) {
                return n.id === "p1" ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
            });
            var fids = [];
            var n;
            while ((n = fnIter.nextNode())) fids.push(n.id);
            var objIter = document.createNodeIterator(r, NodeFilter.SHOW_ELEMENT, {
                acceptNode: function(x) { return x.id === "r" ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT; }
            });
            var o1 = objIter.nextNode().id;
            var o2 = objIter.nextNode().id;
            var oback = objIter.previousNode().id;
            objIter.detach();
            var tw = document.createTreeWalker(r, NodeFilter.SHOW_ELEMENT, function(x) {
                return x.id === "p1" ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
            });
            var t1 = tw.nextNode().id;
            var t2 = tw.nextNode();
            tw.currentNode = document.getElementById("b1");
            var tback = tw.previousNode();
            document.getElementById("out").textContent = [
                fids.join(","), o1, o2, oback, t1, t2 === null, tback === null,
                NodeFilter.SHOW_DOCUMENT, NodeFilter.SHOW_DOCUMENT_TYPE, NodeFilter.SHOW_DOCUMENT_FRAGMENT
            ].join("|");
            "#,
        );
        assert_eq!(got, "r,s1,b1|p1|s1|s1|b1|true|true|256|512|1024");
    }

    #[test]
    fn tree_walker_previous_node_walks_deepest_descendant() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="r"><p id="p1"><span id="s1">a</span></p><b id="b1">c</b></div><div id="out"></div></body></html>"#,
            r#"
            var r = document.getElementById("r");
            var tw = document.createTreeWalker(r, NodeFilter.SHOW_ELEMENT);
            var ids = [];
            var n;
            while ((n = tw.nextNode())) ids.push(n.id);
            var back = [];
            while ((n = tw.previousNode())) back.push(n.id);
            document.getElementById("out").textContent = ids.join(",") + "|" + back.join(",");
            "#,
        );
        assert_eq!(got, "p1,s1,b1|s1,p1");
    }

    #[test]
    fn range_initial_doc_slice_and_delete_collapse() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="d"></div><div id="out"></div></body></html>"#,
            r#"
            var r0 = document.createRange();
            var initOk = r0.startContainer === document && r0.endContainer === document &&
                r0.commonAncestorContainer === document && r0.startOffset === 0 && r0.endOffset === 0 && r0.collapsed;
            var d = document.getElementById("d");
            var t1 = document.createTextNode("Hello Wonderful Kitty");
            var t2 = document.createTextNode("How are you?");
            d.appendChild(t1);
            d.appendChild(t2);
            var r1 = document.createRange();
            r1.setStart(t1, 12);
            r1.setEnd(t2, 0);
            var sliced = r1.toString();
            r1.deleteContents();
            document.getElementById("out").textContent = [initOk, sliced, r1.collapsed, t1.nodeValue].join("|");
            "#,
        );
        assert_eq!(got, "true|ful Kitty|true|Hello Wonder");
    }

    #[test]
    fn dom_exception_constants_create_element_validation_and_ns_prefix() {
        let got = eval_out(
            r#"<!doctype html><html><body><div id="out"></div></body></html>"#,
            r#"
            var constsOk = DOMException.INVALID_CHARACTER_ERR === 5 &&
                DOMException.prototype.INDEX_SIZE_ERR === 1 &&
                DOMException.prototype.DATA_CLONE_ERR === 25 &&
                DOMException.NOT_FOUND_ERR === 8 &&
                document.DOCUMENT_FRAGMENT_NODE === 11 &&
                Node.prototype.ELEMENT_NODE === 1 &&
                Node.prototype.NOTATION_NODE === 12;
            var bad = 0;
            var badNames = ["", "a b", "a<b", "a\0b", "1bad"];
            for (var i = 0; i < badNames.length; i++) {
                try { document.createElement(badNames[i]); } catch (e) { if (e.code === 5 && e.name === "InvalidCharacterError") bad++; }
            }
            var nsBad = 0;
            try { document.createElementNS("http://example.com", "bad name"); } catch (e) { if (e.code === 5) nsBad++; }
            var prefixed = document.createElementNS("http://example.com", "prefix:localname");
            var dt = document.implementation.createDocumentType("html", "-//W3C//DTD HTML 4.01//EN", "http://www.w3.org/TR/html4/strict.dtd");
            var xmlDoc = document.implementation.createDocument("http://example.com/ns", "root", dt);
            var ev = document.createEvent("UIEvent");
            ev.initUIEvent("click", true, true, window, 42);
            document.getElementById("out").textContent = [
                constsOk, bad, nsBad,
                prefixed.tagName, prefixed.nodeName, prefixed.localName, prefixed.prefix,
                dt.nodeType, xmlDoc.documentElement.tagName, xmlDoc.doctype === dt,
                ev.type, ev.bubbles, ev.cancelable, ev.view === window, ev.detail
            ].join("|");
            "#,
        );
        assert_eq!(
            got,
            "true|5|1|prefix:localname|prefix:localname|localname|prefix|10|ROOT|true|click|true|true|true|42"
        );
    }
}
