//! Standard `Node.prototype` URI and namespace lookup members.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, define_stateless_accessor, define_stateless_method, js_bool, js_null, js_str,
};
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::iframe::{read_doc_id, with_doc_dom};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
const MAX_ANCESTOR_HOPS: usize = 512;

/// Install missing `Node.prototype` members (`baseURI`, `lookupPrefix`,
/// `lookupNamespaceURI`, `isDefaultNamespace`).
pub(crate) fn install_node_std_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(vm, proto, "baseURI", Some(node_get_base_uri), None)?;
    define_stateless_method(vm, proto, "lookupPrefix", node_lookup_prefix)?;
    define_stateless_method(vm, proto, "lookupNamespaceURI", node_lookup_namespace_uri)?;
    define_stateless_method(vm, proto, "isDefaultNamespace", node_is_default_namespace)?;
    Ok(())
}

/// Infer SVG or MathML namespace for known foreign element tag names.
pub(crate) fn tag_ns(tag: &str) -> Option<&'static str> {
    if tag.eq_ignore_ascii_case("math") {
        return Some(MATHML_NS);
    }
    let mut buf = [0u8; 16];
    let bytes = tag.as_bytes();
    if bytes.len() > buf.len() {
        return None;
    }
    for (dst, &src) in buf.iter_mut().zip(bytes) {
        *dst = src.to_ascii_lowercase();
    }
    match &buf[..bytes.len()] {
        b"svg" | b"g" | b"path" | b"rect" | b"circle" | b"line" | b"polyline" | b"polygon"
        | b"ellipse" | b"text" | b"tspan" | b"defs" | b"clippath" | b"mask" | b"lineargradient"
        | b"radialgradient" | b"stop" | b"use" | b"symbol" | b"title" | b"desc"
        | b"foreignobject" | b"marker" | b"pattern" | b"filter" | b"image" | b"a" | b"style"
        | b"switch" | b"metadata" | b"set" | b"animate" | b"animatetransform"
        | b"animatemotion" | b"mpath" | b"view" | b"script" | b"template" => Some(SVG_NS),
        s if s.starts_with(b"fe") => Some(SVG_NS),
        _ => None,
    }
}

fn node_get_base_uri(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_handle_from_value(vm, this)
        .map(|h| h.doc_id)
        .unwrap_or_else(|| read_doc_id(vm, this));
    let url = with_bridge(vm, |state| {
        state
            .document_base_url_for(doc_id)
            .unwrap_or("about:blank")
            .to_owned()
    })?;
    js_str(vm, &url)
}

/// Compact namespace classification returned without heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementNsKind {
    Html,
    Svg,
    Other,
}

/// Resolve an element's effective namespace without allocating a `String`.
pub(crate) fn inferred_element_ns_kind<S: std::hash::BuildHasher>(
    dom: &SlabDom,
    explicit: &HashMap<(Option<u32>, u32, u32), Option<String>, S>,
    doc_id: Option<u32>,
    slot: u32,
) -> ElementNsKind {
    let Some(node) = dom.get(slot) else {
        return ElementNsKind::Other;
    };
    let NodeKind::Element { tag } = &node.kind else {
        return ElementNsKind::Other;
    };
    if tag == "#fragment" || tag == "#doctype" {
        return ElementNsKind::Other;
    }
    if !explicit.is_empty()
        && let Some(ns) = explicit.get(&(doc_id, slot, node.generation))
    {
        return match ns.as_deref() {
            Some(HTML_NS) => ElementNsKind::Html,
            Some(SVG_NS) => ElementNsKind::Svg,
            _ => ElementNsKind::Other,
        };
    }
    if tag.eq_ignore_ascii_case("svg") {
        return ElementNsKind::Svg;
    }
    if tag.eq_ignore_ascii_case("math") {
        return ElementNsKind::Other;
    }
    if node.parent == NO_NODE {
        return ElementNsKind::Html;
    }
    let mut cur = node.parent;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(anc) = dom.get(cur) else { break };
        if let Some(t) = anc.tag() {
            if t.eq_ignore_ascii_case("foreignobject") {
                return ElementNsKind::Html;
            }
            if t.eq_ignore_ascii_case("svg") {
                return if tag_ns(tag) == Some(SVG_NS) {
                    ElementNsKind::Svg
                } else {
                    ElementNsKind::Html
                };
            }
            if t.eq_ignore_ascii_case("math") {
                return ElementNsKind::Other;
            }
        }
        cur = anc.parent;
    }
    ElementNsKind::Html
}

/// Resolve an element's effective namespace URI using explicit records or
/// enclosing `<svg>` / `<math>` / `<foreignObject>` ancestors.
pub(crate) fn inferred_element_ns<S: std::hash::BuildHasher>(
    dom: &SlabDom,
    explicit: &HashMap<(Option<u32>, u32, u32), Option<String>, S>,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<String> {
    let node = dom.get(slot)?;
    let NodeKind::Element { tag } = &node.kind else {
        return None;
    };
    if tag == "#fragment" || tag == "#doctype" {
        return None;
    }
    if !explicit.is_empty()
        && let Some(ns) = explicit.get(&(doc_id, slot, node.generation))
    {
        return ns.clone();
    }
    if tag.eq_ignore_ascii_case("svg") {
        return Some(SVG_NS.to_owned());
    }
    if tag.eq_ignore_ascii_case("math") {
        return Some(MATHML_NS.to_owned());
    }
    if node.parent == NO_NODE {
        return Some(HTML_NS.to_owned());
    }
    let mut cur = node.parent;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(anc) = dom.get(cur) else { break };
        if let Some(t) = anc.tag() {
            if t.eq_ignore_ascii_case("foreignobject") {
                return Some(HTML_NS.to_owned());
            }
            if t.eq_ignore_ascii_case("svg") {
                return if tag_ns(tag) == Some(SVG_NS) {
                    Some(SVG_NS.to_owned())
                } else {
                    Some(HTML_NS.to_owned())
                };
            }
            if t.eq_ignore_ascii_case("math") {
                return Some(MATHML_NS.to_owned());
            }
        }
        cur = anc.parent;
    }
    Some(HTML_NS.to_owned())
}

fn find_prefix_on_slot(node: &NodeSlot, ns: &str) -> Option<String> {
    for (k, v) in &node.attrs {
        if v == ns
            && let Some(pfx) = k.strip_prefix("xmlns:")
            && !pfx.is_empty()
        {
            return Some(pfx.to_owned());
        }
    }
    None
}

fn lookup_prefix_for_slot<S: std::hash::BuildHasher>(
    dom: &SlabDom,
    explicit: &HashMap<(Option<u32>, u32, u32), Option<String>, S>,
    doc_id: Option<u32>,
    start: u32,
    ns: &str,
) -> Option<String> {
    if ns == XML_NS {
        return Some("xml".to_owned());
    }
    if ns == XMLNS_NS {
        return Some("xmlns".to_owned());
    }
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let node = dom.get(cur)?;
        if matches!(node.kind, NodeKind::Element { ref tag } if tag != "#doctype" && tag != "#fragment")
        {
            if let Some(pfx) = find_prefix_on_slot(node, ns) {
                return Some(pfx);
            }
            if let Some(tag) = node.tag()
                && let Some((pfx, _)) = tag.split_once(':')
                && inferred_element_ns(dom, explicit, doc_id, cur).as_deref() == Some(ns)
            {
                return Some(pfx.to_owned());
            }
        }
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    None
}

fn node_lookup_prefix(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg(args, 0);
    if raw.is_nullish() {
        return Ok(js_null());
    }
    let ns = vm.format_value(raw);
    if ns.is_empty() {
        return Ok(js_null());
    }
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if matches!(node.kind, NodeKind::Document | NodeKind::ShadowRoot(_))
            || matches!(&node.kind, NodeKind::Element { tag } if tag == "#doctype" || tag == "#fragment")
        {
            return None;
        }
        let start = if matches!(node.kind, NodeKind::Element { .. }) {
            handle.slot
        } else if node.parent != NO_NODE {
            node.parent
        } else {
            return None;
        };
        lookup_prefix_for_slot(
            &state.dom,
            &state.element_namespaces,
            handle.doc_id,
            start,
            &ns,
        )
    })?;
    found.map_or_else(|| Ok(js_null()), |p| js_str(vm, &p))
}

fn lookup_ns_for_slot<S: std::hash::BuildHasher>(
    dom: &SlabDom,
    explicit: &HashMap<(Option<u32>, u32, u32), Option<String>, S>,
    doc_id: Option<u32>,
    start: u32,
    prefix: Option<&str>,
) -> Option<String> {
    if prefix == Some("xml") {
        return Some(XML_NS.to_owned());
    }
    if prefix == Some("xmlns") {
        return Some(XMLNS_NS.to_owned());
    }
    let attr_key = prefix.map(|p| format!("xmlns:{p}"));
    let target_attr = attr_key.as_deref().unwrap_or("xmlns");
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let node = dom.get(cur)?;
        if matches!(node.kind, NodeKind::Element { ref tag } if tag != "#doctype" && tag != "#fragment")
        {
            if let Some(val) = node.attr(target_attr) {
                return (!val.is_empty()).then(|| val.to_owned());
            }
            if let Some(Some(ns)) = explicit.get(&(doc_id, cur, node.generation)) {
                let tag_pfx = node.tag().and_then(|t| t.split_once(':').map(|(p, _)| p));
                if tag_pfx == prefix {
                    return Some(ns.clone());
                }
            }
        }
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    if let Some(ns) = inferred_element_ns(dom, explicit, doc_id, start) {
        let tag_pfx = dom
            .get(start)
            .and_then(NodeSlot::tag)
            .and_then(|t| t.split_once(':').map(|(p, _)| p));
        if tag_pfx == prefix {
            return Some(ns);
        }
    }
    None
}

fn node_lookup_namespace_uri(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg(args, 0);
    let prefix = if raw.is_nullish() {
        None
    } else {
        let s = vm.format_value(raw);
        (!s.is_empty()).then_some(s)
    };
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        let start = match &node.kind {
            NodeKind::Document => state
                .dom
                .get(state.dom.document_slot())?
                .children
                .iter()
                .copied()
                .find(|&c| {
                    state
                        .dom
                        .get(c)
                        .and_then(NodeSlot::tag)
                        .is_some_and(|t| t != "#doctype" && t != "#fragment")
                })?,
            NodeKind::Element { tag } if tag == "#doctype" || tag == "#fragment" => return None,
            NodeKind::ShadowRoot(_) => return None,
            NodeKind::Element { .. } => handle.slot,
            _ if node.parent != NO_NODE => node.parent,
            _ => return None,
        };
        lookup_ns_for_slot(
            &state.dom,
            &state.element_namespaces,
            handle.doc_id,
            start,
            prefix.as_deref(),
        )
    })?;
    found.map_or_else(|| Ok(js_null()), |ns| js_str(vm, &ns))
}

fn node_is_default_namespace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg(args, 0);
    let expected = if raw.is_nullish() {
        None
    } else {
        let s = vm.format_value(raw);
        (!s.is_empty()).then_some(s)
    };
    let default_val = node_lookup_namespace_uri(vm, this, &[js_null()])?;
    let actual = if default_val.is_nullish() {
        None
    } else {
        Some(vm.format_value(default_val))
    };
    Ok(js_bool(actual == expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn svg_template_uses_svg_namespace_without_content_property() {
        assert_eq!(tag_ns("template"), Some(SVG_NS));
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            const p = new DOMParser();
            const d1 = p.parseFromString("<!DOCTYPE html><svg><template>text</template></svg>", "text/html");
            const t1 = d1.querySelector("template");
            const d2 = document.implementation.createHTMLDocument();
            d2.body.innerHTML = "<svg><template></template></svg>";
            d2.querySelector("template").innerHTML = "text";
            const t2 = d2.querySelector("template");
            document.getElementById("out").textContent = [
                t1.textContent,
                t1.namespaceURI,
                String("content" in t1),
                t2.textContent,
                t2.namespaceURI,
                String("content" in t2),
            ].join("|");
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval svg template test");
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(
            dom.text_content(out.slot_index),
            "text|http://www.w3.org/2000/svg|false|text|http://www.w3.org/2000/svg|false"
        );
    }
}
