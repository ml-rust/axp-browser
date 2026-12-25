//! Standard `DocumentType.prototype`, `Text.prototype`, and
//! `DocumentFragment.prototype` members, plus prototype batch installer.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::ecmar_rt::{
    StatelessMethodFn, define_stateless_accessor, define_stateless_method, js_null, js_num, js_str,
};
use crate::js::element::{
    ElementHandle, make_element_object, require_live_handle, with_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

use super::doc_std::{install_document_std_proto, is_real_element};

/// Install standard members across `Document`, `DocumentType`, `Text`, and
/// `DocumentFragment` prototypes.
pub(crate) fn install_std_node_protos(
    vm: &mut Vm,
    document_proto: Option<Handle>,
    doc_type_proto: Option<Handle>,
    text_proto: Option<Handle>,
    doc_fragment_proto: Option<Handle>,
) {
    if let Some(text_proto) = text_proto {
        let _ = define_stateless_method(
            vm,
            text_proto,
            "splitText",
            crate::js::events::text_split_text,
        );
        let _ = install_text_std_proto(vm, text_proto);
    }
    if let Some(doc_proto) = document_proto {
        let _ = install_document_std_proto(vm, doc_proto);
    }
    if let Some(doc_type_proto) = doc_type_proto {
        let _ = install_document_type_proto(vm, doc_type_proto);
    }
    if let Some(frag_proto) = doc_fragment_proto {
        let _ = install_fragment_std_proto(vm, frag_proto);
    }
}

fn install_document_type_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(vm, proto, "name", Some(doctype_get_name), None)?;
    define_stateless_accessor(vm, proto, "publicId", Some(doctype_get_public_id), None)?;
    define_stateless_accessor(vm, proto, "systemId", Some(doctype_get_system_id), None)?;
    let methods: [(&str, StatelessMethodFn); 4] = [
        ("before", crate::js::dom_constructors::char_data_before),
        ("after", crate::js::dom_constructors::char_data_after),
        (
            "replaceWith",
            crate::js::dom_constructors::char_data_replace_with,
        ),
        ("remove", crate::js::element::element_remove),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

fn install_text_std_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(vm, proto, "wholeText", Some(text_get_whole_text), None)?;
    define_stateless_accessor(
        vm,
        proto,
        "assignedSlot",
        Some(text_get_assigned_slot),
        None,
    )?;
    Ok(())
}

fn install_fragment_std_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_method(vm, proto, "getElementById", fragment_get_element_by_id)?;
    define_stateless_accessor(
        vm,
        proto,
        "childElementCount",
        Some(fragment_get_child_element_count),
        None,
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "children",
        Some(crate::js::observer::element_get_children),
        None,
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "firstElementChild",
        Some(crate::js::observer::element_get_first_element_child),
        None,
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "lastElementChild",
        Some(crate::js::dom_extras::traversal::el_get_last_el_child),
        None,
    )?;
    define_stateless_method(
        vm,
        proto,
        "append",
        crate::js::dom_extras::element::element_append,
    )?;
    define_stateless_method(
        vm,
        proto,
        "prepend",
        crate::js::dom_constructors::node_prepend,
    )?;
    define_stateless_method(
        vm,
        proto,
        "replaceChildren",
        crate::js::dom_extras::traversal::el_replace_children,
    )?;
    Ok(())
}

fn doctype_attr_getter(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let val = with_live_handle(vm, this, |_st, _h, n| n.attr(attr).unwrap_or("").to_owned())?;
    js_str(vm, &val)
}

fn doctype_get_name(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    doctype_attr_getter(vm, this, "name")
}

fn doctype_get_public_id(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    doctype_attr_getter(vm, this, "publicId")
}

fn doctype_get_system_id(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    doctype_attr_getter(vm, this, "systemId")
}

fn text_get_whole_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let combined = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(start_node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return String::new();
        };
        if !matches!(start_node.kind, NodeKind::Text(_)) {
            return String::new();
        }
        let mut first = handle.slot;
        while let Some(n) = state.dom.get(first) {
            if n.prev_sibling == NO_NODE {
                break;
            }
            if state
                .dom
                .get(n.prev_sibling)
                .is_some_and(|p| matches!(p.kind, NodeKind::Text(_)))
            {
                first = n.prev_sibling;
            } else {
                break;
            }
        }
        let mut out = String::new();
        let mut cur = first;
        while cur != NO_NODE {
            let Some(n) = state.dom.get(cur) else { break };
            match &n.kind {
                NodeKind::Text(t) => out.push_str(t),
                _ => break,
            }
            cur = n.next_sibling;
        }
        out
    })?;
    js_str(vm, &combined)
}

fn text_get_assigned_slot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let sr_slot = state.dom.get(node.parent)?.shadow_root?;
        let mut stack = vec![sr_slot];
        while let Some(idx) = stack.pop() {
            let Some(s) = state.dom.get(idx) else {
                continue;
            };
            if s.tag().is_some_and(|t| t.eq_ignore_ascii_case("slot")) {
                let name = s.attr("name").unwrap_or("");
                if name.is_empty() {
                    return Some(ElementHandle {
                        slot: s.slot_index,
                        generation: s.generation,
                        doc_id: handle.doc_id,
                    });
                }
            }
            stack.extend(s.children.iter().rev().copied());
        }
        None
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn fragment_get_element_by_id(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let id = arg_str_cow(vm, args, 0);
    if id.is_empty() {
        return Ok(js_null());
    }
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        let mut stack: Vec<u32> = state
            .dom
            .get_checked(handle.slot, handle.generation)?
            .children
            .iter()
            .rev()
            .copied()
            .collect();
        while let Some(idx) = stack.pop() {
            let Some(node) = state.dom.get(idx) else {
                continue;
            };
            if is_real_element(node) && node.attr("id") == Some(id.as_ref()) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                });
            }
            stack.extend(node.children.iter().rev().copied());
        }
        None
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn fragment_get_child_element_count(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let count = with_live_handle(vm, this, |state, _h, node| {
        node.children
            .iter()
            .filter(|&&c| state.dom.get(c).is_some_and(is_real_element))
            .count()
    })?;
    Ok(js_num(count as f64))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    fn eval_out(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/page.html"),
                None,
                &cache,
            )
            .expect("eval script");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        dom.text_content(out.slot_index)
    }

    #[test]
    fn node_prototype_inheritance_and_basic_doc_props() {
        let html = r#"<!doctype html><html><head><title>T</title></head><body><div id="out"></div></body></html>"#;
        let out = eval_out(
            html,
            r##"
            var newdoc = document.implementation.createHTMLDocument("Sub");
            var dt = document.doctype;
            var el = document.createElement("div");
            var tx = document.createTextNode("hi");
            var fr = document.createDocumentFragment();
            var chainOk = [
                document instanceof Document,
                document instanceof Node,
                document instanceof EventTarget,
                newdoc instanceof Document,
                newdoc instanceof Node,
                dt instanceof DocumentType,
                dt instanceof Node,
                el instanceof Element,
                el instanceof Node,
                tx instanceof Text,
                tx instanceof CharacterData,
                tx instanceof Node,
                fr instanceof DocumentFragment,
                fr instanceof Node,
            ].every(Boolean);
            var docPropsOk = [
                document.nodeType === 9,
                document.nodeName === "#document",
                document.isConnected === true,
                document.ownerDocument === null,
                document.nodeValue === null,
                document.textContent === null,
                document.previousSibling === null,
                document.nextSibling === null,
                document.firstChild === dt,
                document.childNodes.length >= 2,
                document.contains(document.body) === true,
                document.contains(el) === false,
                document.isSameNode(document) === true,
                document.isEqualNode(document) === true,
                document.baseURI === "https://example.test/page.html",
                document.characterSet === "UTF-8",
                document.charset === "UTF-8",
                document.inputEncoding === "UTF-8",
                document.contentType === "text/html",
                document.hidden === false,
                document.visibilityState === "visible",
                /^\d{2}\/\d{2}\/\d{4} \d{2}:\d{2}:\d{2}$/.test(document.lastModified),
            ].every(Boolean);
            var dtOk = [
                dt.nodeType === 10,
                dt.nodeName === "html",
                dt.name === "html",
                dt.publicId === "",
                dt.systemId === "",
                typeof dt.before === "function",
                typeof dt.after === "function",
                typeof dt.replaceWith === "function",
                typeof dt.remove === "function",
            ].every(Boolean);
            document.dir = "rtl";
            var dirOk = document.dir === "rtl" && document.documentElement.getAttribute("dir") === "rtl";
            document.designMode = "ON";
            var dmOn = document.designMode === "on";
            document.designMode = "invalid";
            var dmStay = document.designMode === "on";
            document.designMode = "off";
            var dmOff = document.designMode === "off";
            document.getElementById("out").textContent = [chainOk, docPropsOk, dtOk, dirOk, dmOn && dmStay && dmOff].join("|");
            "##,
        );
        assert_eq!(out, "true|true|true|true|true");
    }

    #[test]
    fn document_collections_ns_attrs_adopt_and_clone() {
        let html = r#"<!doctype html><html><head><title>T</title></head><body>
            <img id="i1" src="x.png">
            <embed id="e1" src="y.bin">
            <a id="l1" href="/a" name="anc1">a</a>
            <a id="a2" name="anc2">nohref</a>
            <form id="f1"></form>
            <svg id="sv"><rect id="rc"/></svg>
            <div id="out"></div>
        </body></html>"#;
        let out = eval_out(
            html,
            r#"
            var newdoc = document.implementation.createHTMLDocument("Sub");
            var colOk = [
                document.images.length === 1,
                document.embeds.length === 1,
                document.plugins.length === 1,
                document.links.length === 1,
                document.forms.length === 1,
                document.anchors.length === 2,
                document.scripts.length === 0,
                document.all.length >= 8,
            ].every(Boolean);
            var svgEls = document.getElementsByTagNameNS("http://www.w3.org/2000/svg", "rect");
            var starEls = document.getElementsByTagNameNS("http://www.w3.org/2000/svg", "*");
            var nsOk = (svgEls.length === 1 && svgEls[0].id === "rc" && starEls.length === 2)
                ? true
                : ("svg=" + svgEls.length + ",star=" + starEls.length + ",id=" + (svgEls[0] && svgEls[0].id));
            var a1 = document.createAttribute("Data-Foo");
            var a2 = document.createAttributeNS("http://www.w3.org/1999/xlink", "xlink:href");
            var attrOk = [
                a1.nodeType === 2,
                a1.name === "data-foo",
                a1.localName === "data-foo",
                a1.namespaceURI === null,
                a1.prefix === null,
                a1.ownerElement === null,
                a1.specified === true,
                a2.nodeType === 2,
                a2.name === "xlink:href",
                a2.localName === "href",
                a2.prefix === "xlink",
                a2.namespaceURI === "http://www.w3.org/1999/xlink",
            ].every(Boolean);
            var subEl = newdoc.createElement("span");
            newdoc.body.appendChild(subEl);
            var adopted = document.adoptNode(subEl);
            var adoptOk = adopted === subEl && adopted.parentNode === null && adopted.ownerDocument === document;
            var cloned = document.cloneNode(true);
            var cloneOk = cloned instanceof Document && cloned !== document && cloned.getElementsByTagName("form").length === 1;
            document.getElementById("out").textContent = [colOk, nsOk, attrOk, adoptOk, cloneOk].join("|");
            "#,
        );
        assert_eq!(out, "true|true|true|true|true");
    }

    #[test]
    fn text_fragment_namespace_and_replace_children_members() {
        let html = r#"<!doctype html><html><body><div id="out"></div></body></html>"#;
        let out = eval_out(
            html,
            r#"
            var box = document.createElement("div");
            var t1 = document.createTextNode("hel");
            var t2 = document.createTextNode("lo");
            var sp = document.createElement("span");
            var t3 = document.createTextNode("!");
            box.appendChild(t1);
            box.appendChild(t2);
            box.appendChild(sp);
            box.appendChild(t3);
            var wholeOk = t1.wholeText === "hello" && t2.wholeText === "hello" && t3.wholeText === "!";

            var host = document.createElement("div");
            var sr = host.attachShadow({ mode: "open" });
            var slotEl = document.createElement("slot");
            sr.appendChild(slotEl);
            var slottedText = document.createTextNode("in-slot");
            host.appendChild(slottedText);
            var slotOk = slottedText.assignedSlot === slotEl && t1.assignedSlot === null;

            var frag = document.createDocumentFragment();
            frag.appendChild(document.createTextNode("txt"));
            var p1 = document.createElement("p");
            p1.id = "target";
            var p2 = document.createElement("p");
            frag.appendChild(p1);
            frag.appendChild(p2);
            var fragOk = frag.childElementCount === 2 && frag.getElementById("target") === p1 && frag.getElementById("missing") === null;

            var nsEl = document.createElement("div");
            nsEl.setAttribute("xmlns:foo", "https://foo.example/ns");
            nsEl.setAttribute("xmlns", "https://default.example/ns");
            var nsChild = document.createElement("span");
            nsEl.appendChild(nsChild);
            var lookupOk = [
                nsChild.lookupNamespaceURI("foo") === "https://foo.example/ns",
                nsChild.lookupNamespaceURI(null) === "https://default.example/ns",
                nsChild.lookupPrefix("https://foo.example/ns") === "foo",
                nsChild.isDefaultNamespace("https://default.example/ns") === true,
                nsChild.isDefaultNamespace("https://other.example/ns") === false,
                nsChild.lookupNamespaceURI("xml") === "http://www.w3.org/XML/1998/namespace",
            ].every(Boolean);

            var nd = document.implementation.createHTMLDocument("R");
            var newRoot = nd.createElement("html");
            var newDt = nd.implementation.createDocumentType("html", "", "");
            nd.replaceChildren(newDt, newRoot);
            var repOk = nd.childNodes.length === 2 && nd.doctype === newDt && nd.documentElement === newRoot;

            document.getElementById("out").textContent = [wholeOk, slotOk, fragOk, lookupOk, repOk].join("|");
            "#,
        );
        assert_eq!(out, "true|true|true|true|true");
    }

    #[test]
    fn standard_members_probe_matches_expected_omissions() {
        let html = r#"<!doctype html><title>x</title><body><p id="out"></p></body>"#;
        let out = eval_out(
            html,
            r#"
            var node = "nodeType nodeName baseURI isConnected ownerDocument getRootNode parentNode parentElement hasChildNodes childNodes firstChild lastChild previousSibling nextSibling nodeValue textContent normalize cloneNode isEqualNode isSameNode compareDocumentPosition contains lookupPrefix lookupNamespaceURI isDefaultNamespace insertBefore appendChild replaceChild removeChild addEventListener dispatchEvent";
            var L = {
                document: [document, node + " implementation URL documentURI compatMode characterSet charset inputEncoding contentType doctype documentElement getElementsByTagName getElementsByTagNameNS getElementsByClassName createElement createElementNS createDocumentFragment createTextNode createCDATASection createComment createProcessingInstruction importNode adoptNode createAttribute createAttributeNS createEvent createRange createNodeIterator createTreeWalker location domain referrer cookie lastModified readyState title dir body head images embeds plugins links forms scripts getElementsByName currentScript open close write writeln defaultView hasFocus designMode execCommand queryCommandSupported hidden visibilityState activeElement styleSheets adoptedStyleSheets fonts elementFromPoint elementsFromPoint caretRangeFromPoint scrollingElement fullscreenElement exitFullscreen pointerLockElement getSelection children firstElementChild lastElementChild childElementCount append prepend replaceChildren querySelector querySelectorAll createExpression evaluate timeline getAnimations startViewTransition all anchors"],
                text: [document.createTextNode("x"), node + " data length substringData appendData insertData deleteData replaceData before after replaceWith remove splitText wholeText assignedSlot"],
                fragment: [document.createDocumentFragment(), node + " getElementById children firstElementChild lastElementChild childElementCount append prepend replaceChildren querySelector querySelectorAll"],
                newdoc: [document.implementation.createHTMLDocument(""), node + " documentElement body head title createElement importNode adoptNode querySelector getElementById childNodes doctype"],
                doctype: [document.doctype || {}, node + " name publicId systemId before after replaceWith remove"],
            };
            var parts = [];
            for (var k in L) {
                var m = L[k][1].split(" ").filter(function(x) {
                    try {
                        return !(x in L[k][0]) && L[k][0][x] === undefined;
                    } catch (e) {
                        return true;
                    }
                });
                parts.push(k + ":" + m.join(","));
            }
            document.getElementById("out").textContent = parts.join(" | ");
            "#,
        );
        assert_eq!(
            out,
            "document:pointerLockElement,createExpression,evaluate,timeline,getAnimations,startViewTransition | text: | fragment: | newdoc: | doctype:"
        );
    }
}
