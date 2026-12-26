//! HTML fragment insertion helpers (`appendHTML`, `prependHTML`, `beforeHTML`,
//! `afterHTML`, `replaceWithHTML`, `setHTMLUnsafe`, and `Range.createContextualFragment`)
//! shared by `Element`, `Document`, `ShadowRoot`, and `DocumentFragment`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::{check_string_limit, read_str_arg, with_bridge};
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::ecmar_rt::{define_stateless_method, js_undef, throw_dom_exception};
use crate::js::element::{ElementHandle, make_element_object, reclaim_unwrapped_subtrees};
use crate::js::iframe::with_doc_dom;

fn is_script_slot(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .and_then(NodeSlot::tag)
        .is_some_and(|t| t.eq_ignore_ascii_case("script"))
}

fn strip_scripts_in_subtree(dom: &mut SlabDom, slot: u32, depth: usize) {
    if depth > 64 {
        return;
    }
    let children = dom.get(slot).map_or_else(Vec::new, |n| n.children.clone());
    for child in children {
        if is_script_slot(dom, child) {
            dom.detach(child);
        } else {
            strip_scripts_in_subtree(dom, child, depth.saturating_add(1));
        }
    }
}

fn check_hierarchy_insert(
    dom: &SlabDom,
    parent_slot: u32,
    slots: &[u32],
    exclude_slot: Option<u32>,
) -> Result<(), &'static str> {
    let Some(parent) = dom.get(parent_slot) else {
        return Ok(());
    };
    match &parent.kind {
        NodeKind::Text(_)
        | NodeKind::Comment(_)
        | NodeKind::CDataSection(_)
        | NodeKind::ProcessingInstruction { .. } => {
            return Err("This node type does not support child insertion.");
        }
        NodeKind::Document => {}
        NodeKind::Element { tag } if tag == "#doctype" => {
            return Err("Cannot insert children into a DocumentType node.");
        }
        _ => return Ok(()),
    }
    let existing_elems = parent
        .children
        .iter()
        .copied()
        .filter(|&c| Some(c) != exclude_slot)
        .filter(|&c| {
            dom.get(c)
                .and_then(NodeSlot::tag)
                .is_some_and(|t| t != "#doctype" && t != "#fragment")
        })
        .count();
    let mut new_elems = 0usize;
    for &s in slots {
        let Some(node) = dom.get(s) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(_) | NodeKind::CDataSection(_) => {
                return Err("Cannot insert Text node as a child of Document.");
            }
            NodeKind::Element { tag } if tag != "#doctype" && tag != "#fragment" => {
                new_elems = new_elems.saturating_add(1);
            }
            _ => {}
        }
    }
    if existing_elems.saturating_add(new_elems) > 1 {
        return Err("Only one element on document allowed.");
    }
    Ok(())
}

fn parse_html_fragment_slots(
    vm: &mut Vm,
    parent: &ElementHandle,
    html: &str,
    safe: bool,
) -> EcmaResult<Vec<u32>> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(html, max_bytes, "HTML fragment")?;
    if html.is_empty() {
        return Ok(Vec::new());
    }
    with_doc_dom(vm, parent.doc_id, |state| {
        let context = state
            .dom
            .get(parent.slot)
            .and_then(NodeSlot::tag)
            .filter(|t| !t.starts_with('#'))
            .unwrap_or("div")
            .to_owned();
        let tmp = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        state.dom.parse_html_fragment_into(tmp, &context, html);
        let mut children = state.dom.clear_children(tmp);
        if safe {
            children.retain(|&c| {
                if is_script_slot(&state.dom, c) {
                    state.dom.detach(c);
                    false
                } else {
                    strip_scripts_in_subtree(&mut state.dom, c, 0);
                    true
                }
            });
        }
        for &c in &children {
            state.dom.detach(c);
        }
        state.dom_mutated = true;
        children
    })
}

fn insert_html_children(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    prepend: bool,
    safe: bool,
) -> EcmaResult<JsValue> {
    let parent = crate::js::element::require_live_handle(vm, this)?;
    let slots = parse_html_fragment_slots(vm, &parent, &read_str_arg(vm, args, 0), safe)?;
    let res = with_doc_dom(vm, parent.doc_id, |state| {
        check_hierarchy_insert(&state.dom, parent.slot, &slots, None)?;
        let first = state
            .dom
            .get_checked(parent.slot, parent.generation)
            .and_then(|n| n.children.first().copied())
            .unwrap_or(NO_NODE);
        for s in slots {
            if prepend && first != NO_NODE {
                let _ = state.dom.insert_before(parent.slot, s, first);
            } else {
                state.dom.append_child(parent.slot, s);
            }
        }
        state.dom_mutated = true;
        Ok(())
    })?;
    res.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    Ok(js_undef())
}

fn insert_html_relative(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    after: bool,
    replace: bool,
    safe: bool,
) -> EcmaResult<JsValue> {
    let target = crate::js::element::require_live_handle(vm, this)?;
    let Some((parent, pos)) = with_doc_dom(vm, target.doc_id, |state| {
        let node = state.dom.get_checked(target.slot, target.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let p = state.dom.get(node.parent)?;
        let pos = p.children.iter().position(|&c| c == target.slot)?;
        Some((
            ElementHandle {
                slot: node.parent,
                generation: p.generation,
                doc_id: target.doc_id,
            },
            pos,
        ))
    })?
    else {
        return Ok(js_undef());
    };
    let slots = parse_html_fragment_slots(vm, &parent, &read_str_arg(vm, args, 0), safe)?;
    let exclude = replace.then_some(target.slot);
    let res = with_doc_dom(vm, target.doc_id, |state| {
        check_hierarchy_insert(&state.dom, parent.slot, &slots, exclude)?;
        let mut at = if after { pos + 1 } else { pos };
        for s in slots {
            let ref_slot = state
                .dom
                .get(parent.slot)
                .and_then(|p| p.children.get(at).copied())
                .unwrap_or(NO_NODE);
            if ref_slot == NO_NODE {
                state.dom.append_child(parent.slot, s);
            } else {
                let _ = state.dom.insert_before(parent.slot, s, ref_slot);
            }
            at = at.saturating_add(1);
        }
        if replace {
            state.dom.detach(target.slot);
        }
        state.dom_mutated = true;
        Ok(())
    })?;
    res.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    Ok(js_undef())
}

/// Parse an HTML string (safe mode, stripping `<script>`) and append its nodes to `this`.
pub(crate) fn node_append_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, false, true)
}

/// Parse an HTML string (unsafe, keeping `<script>`) and append its nodes to `this`.
pub(crate) fn node_append_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, false, false)
}

/// Parse an HTML string (safe mode, stripping `<script>`) and prepend its nodes to `this`.
pub(crate) fn node_prepend_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, true, true)
}

/// Parse an HTML string (unsafe, keeping `<script>`) and prepend its nodes to `this`.
pub(crate) fn node_prepend_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, true, false)
}

/// Parse an HTML string (safe mode, stripping `<script>`) and insert its nodes before `this`.
pub(crate) fn node_before_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, false, true)
}

/// Parse an HTML string (unsafe, keeping `<script>`) and insert its nodes before `this`.
pub(crate) fn node_before_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, false, false)
}

/// Parse an HTML string (safe mode, stripping `<script>`) and insert its nodes after `this`.
pub(crate) fn node_after_html(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, true, false, true)
}

/// Parse an HTML string (unsafe, keeping `<script>`) and insert its nodes after `this`.
pub(crate) fn node_after_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, true, false, false)
}

/// Parse an HTML string (safe mode, stripping `<script>`) and replace `this` with its nodes.
pub(crate) fn node_replace_with_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, true, true)
}

/// Parse an HTML string (unsafe, keeping `<script>`) and replace `this` with its nodes.
pub(crate) fn node_replace_with_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, true, false)
}

/// Implementation of `Element.prototype.setHTMLUnsafe(html)`.
pub(crate) fn element_set_html_unsafe(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = crate::js::element::require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let html = read_str_arg(vm, args, 0);
    check_string_limit(&html, max_bytes, "setHTMLUnsafe")?;
    let is_empty = html.is_empty();
    let is_plain_text = !is_empty && !html.contains('<') && !html.contains('&');
    let removed_iframes = with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
        {
            return Vec::new();
        }
        let existing_children = state.dom.clear_children(handle.slot);
        let iframes = if !state.child_frames.is_empty() && !existing_children.is_empty() {
            crate::js::iframe_globals::collect_removed_iframes(&state.dom, &existing_children)
        } else {
            Vec::new()
        };
        if !existing_children.is_empty() {
            reclaim_unwrapped_subtrees(vm, &mut state.dom, handle.doc_id, &existing_children);
        }
        if is_plain_text {
            let txt_slot = state.dom.alloc_slot(NodeKind::Text(html), Vec::new());
            state.dom.append_child(handle.slot, txt_slot);
        } else if !is_empty {
            let context_tag = state
                .dom
                .get(handle.slot)
                .and_then(NodeSlot::tag)
                .unwrap_or("div")
                .to_owned();
            state
                .dom
                .parse_html_fragment_into(handle.slot, &context_tag, &html);
        }
        state.dom_mutated = true;
        iframes
    })?;
    crate::js::iframe_globals::cleanup_removed_iframes(vm, handle.doc_id, &removed_iframes);
    if !is_empty && !is_plain_text {
        upgrade_custom_elements_in_subtree(vm, handle)?;
    }
    Ok(js_undef())
}

/// Implementation of `Range.prototype.createContextualFragment(fragment)`.
pub(crate) fn range_create_contextual_fragment(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let range = crate::js::dom_ranges::read_range(vm, this)?;
    let html = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "createContextualFragment")?;
    let doc_id = range.doc_id;
    let frag_handle = with_doc_dom(vm, doc_id, |state| {
        let context_tag = range
            .start_container
            .as_ref()
            .and_then(|sc| {
                let node = state.dom.get_checked(sc.slot, sc.generation)?;
                match &node.kind {
                    NodeKind::Element { tag } => {
                        if tag.eq_ignore_ascii_case("html") || tag.starts_with('#') {
                            Some("body".to_owned())
                        } else {
                            Some(tag.clone())
                        }
                    }
                    NodeKind::Document | NodeKind::ShadowRoot(_) => Some("body".to_owned()),
                    NodeKind::Text(_)
                    | NodeKind::Comment(_)
                    | NodeKind::CDataSection(_)
                    | NodeKind::ProcessingInstruction { .. } => {
                        let parent = state.dom.get(node.parent)?;
                        parent.tag().map(|t| {
                            if t.eq_ignore_ascii_case("html") || t.starts_with('#') {
                                "body".to_owned()
                            } else {
                                t.to_owned()
                            }
                        })
                    }
                }
            })
            .unwrap_or_else(|| "body".to_owned());
        let frag_slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        if !html.is_empty() {
            state
                .dom
                .parse_html_fragment_into(frag_slot, &context_tag, &html);
        }
        state.dom_mutated = true;
        let generation = state.dom.get(frag_slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot: frag_slot,
            generation,
            doc_id,
        }
    })?;
    let obj = make_element_object(frag_handle, vm)?;
    if let Some(proto_h) =
        crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| p.doc_fragment_proto)
        && let Some(mut js_obj) = vm.heap.obj_mut(obj)
    {
        js_obj.set_proto(Some(proto_h));
    }
    Ok(JsValue::from_handle(obj))
}

pub(crate) fn attach_doc_fragment_html_methods(vm: &mut Vm) {
    type M = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    if let Some(doc_proto) =
        crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| p.document_proto)
    {
        for (name, f) in [
            (
                "querySelector",
                crate::js::dom_bridge::document_query_selector as M,
            ),
            (
                "querySelectorAll",
                crate::js::web_apis::document_query_selector_all,
            ),
        ] {
            let _ = define_stateless_method(vm, doc_proto, name, f);
        }
    }
    let Some(proto) =
        crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| p.doc_fragment_proto)
    else {
        return;
    };
    for (name, f) in [
        ("appendHTML", node_append_html as M),
        ("appendHTMLUnsafe", node_append_html_unsafe),
        ("prependHTML", node_prepend_html),
        ("prependHTMLUnsafe", node_prepend_html_unsafe),
        ("querySelector", crate::js::dom_extras::el_query_selector),
        (
            "querySelectorAll",
            crate::js::dom_extras::el_query_selector_all,
        ),
    ] {
        let _ = define_stateless_method(vm, proto, name, f);
    }
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            out.push_str(&rest[amp..]);
            return out;
        };
        let ent = &after[..semi];
        match ent {
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "amp" => out.push('&'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                out.push('&');
                out.push_str(ent);
                out.push(';');
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

type XmlTagAttrs = (Vec<(String, String)>, bool);

fn parse_xml_attrs(raw: &str) -> Result<XmlTagAttrs, &'static str> {
    let s = raw.trim();
    let (body, self_closing) = match s.strip_suffix('/') {
        Some(b) => (b.trim_end(), true),
        None => (s, false),
    };
    let mut attrs = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            return Err("Malformed XML attribute");
        };
        let name = rest[..eq].trim();
        if name.is_empty() {
            return Err("Empty XML attribute name");
        }
        let after_eq = rest[eq + 1..].trim_start();
        let Some(quote) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') else {
            return Err("Unquoted XML attribute value");
        };
        let val_rest = &after_eq[quote.len_utf8()..];
        let Some(end_q) = val_rest.find(quote) else {
            return Err("Unterminated XML attribute value");
        };
        attrs.push((name.to_owned(), decode_xml_entities(&val_rest[..end_q])));
        rest = val_rest[end_q + quote.len_utf8()..].trim_start();
    }
    Ok((attrs, self_closing))
}

fn parse_xml_markup_step(
    dom: &mut SlabDom,
    root: u32,
    stack: &mut Vec<(u32, String)>,
    root_elems: &mut usize,
    rest: &str,
) -> Result<usize, &'static str> {
    if let Some(after) = rest.strip_prefix("<!--") {
        let Some(end) = after.find("-->") else {
            return Err("Unclosed XML comment");
        };
        let slot = dom.alloc_slot(NodeKind::Comment(after[..end].to_owned()), Vec::new());
        dom.append_child(stack.last().map_or(root, |(p, _)| *p), slot);
        return Ok(4 + end + 3);
    }
    if let Some(after) = rest.strip_prefix("<![CDATA[") {
        let Some(end) = after.find("]]>") else {
            return Err("Unclosed CDATA section");
        };
        let parent = stack.last().map_or(root, |(p, _)| *p);
        if parent == root {
            return Err("CDATA section outside root element");
        }
        let slot = dom.alloc_slot(NodeKind::CDataSection(after[..end].to_owned()), Vec::new());
        dom.append_child(parent, slot);
        return Ok(9 + end + 3);
    }
    if let Some(after) = rest.strip_prefix("<?") {
        let Some(end) = after.find("?>") else {
            return Err("Unclosed processing instruction");
        };
        let body = &after[..end];
        let (target, data) = match body.find(char::is_whitespace) {
            Some(ws) => (body[..ws].trim(), body[ws..].trim()),
            None => (body.trim(), ""),
        };
        if target.eq_ignore_ascii_case("xml") {
            if !stack.is_empty() || *root_elems > 0 {
                return Err("Misplaced XML declaration");
            }
        } else {
            let slot = dom.alloc_slot(
                NodeKind::ProcessingInstruction {
                    target: target.to_owned(),
                    data: data.to_owned(),
                },
                Vec::new(),
            );
            dom.append_child(stack.last().map_or(root, |(p, _)| *p), slot);
        }
        return Ok(2 + end + 2);
    }
    if let Some(after) = rest.strip_prefix("</") {
        let Some(gt) = after.find('>') else {
            return Err("Unclosed end tag");
        };
        let name = after[..gt].trim();
        let Some((_, expected)) = stack.pop() else {
            return Err("Unexpected closing tag");
        };
        if name != expected {
            return Err("Mismatched closing tag");
        }
        return Ok(2 + gt + 1);
    }
    let after = &rest[1..];
    if after.starts_with('!') {
        let Some(gt) = after.find('>') else {
            return Err("Unclosed declaration");
        };
        return Ok(1 + gt + 1);
    }
    let Some(gt) = after.find('>') else {
        return Err("Unclosed start tag");
    };
    let inner = &after[..gt];
    let (tag, attr_raw) = match inner.find(|c: char| c.is_whitespace() || c == '/') {
        Some(i) => (&inner[..i], &inner[i..]),
        None => (inner, ""),
    };
    if tag.is_empty() || !crate::js::dom_extras::is_valid_xml_name(tag) {
        return Err("Invalid XML tag name");
    }
    let (attrs, self_closing) = parse_xml_attrs(attr_raw)?;
    let parent = stack.last().map_or(root, |(p, _)| *p);
    if parent == root {
        *root_elems = root_elems.saturating_add(1);
        if *root_elems > 1 {
            return Err("Multiple root elements");
        }
    }
    let slot = dom.alloc_slot(
        NodeKind::Element {
            tag: tag.to_owned(),
        },
        attrs,
    );
    dom.append_child(parent, slot);
    if !self_closing {
        stack.push((slot, tag.to_owned()));
    }
    Ok(1 + gt + 1)
}

fn parse_xml_nodes(dom: &mut SlabDom, input: &str) -> Result<(), &'static str> {
    let root = dom.document_slot();
    let mut stack: Vec<(u32, String)> = Vec::new();
    let mut rest = input.trim_start();
    let mut root_elems = 0usize;
    if rest.is_empty() {
        return Err("Empty XML document");
    }
    while !rest.is_empty() {
        if rest.starts_with('<') {
            let consumed = parse_xml_markup_step(dom, root, &mut stack, &mut root_elems, rest)?;
            rest = &rest[consumed..];
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let txt = &rest[..end];
            if let Some(&(parent, _)) = stack.last() {
                let slot = dom.alloc_slot(NodeKind::Text(decode_xml_entities(txt)), Vec::new());
                dom.append_child(parent, slot);
            } else if !txt.trim().is_empty() {
                return Err("Text outside root element");
            }
            rest = &rest[end..];
        }
    }
    if !stack.is_empty() {
        return Err("Unclosed XML element");
    }
    if root_elems == 0 {
        return Err("Missing root XML element");
    }
    Ok(())
}

/// Parse an XML string into `dom`, emitting `<parsererror>` if malformed.
pub(crate) fn parse_xml_into_dom(dom: &mut SlabDom, input: &str) {
    if let Err(msg) = parse_xml_nodes(dom, input) {
        let root = dom.document_slot();
        let _ = dom.clear_children(root);
        let err_el = dom.alloc_slot(
            NodeKind::Element {
                tag: "parsererror".to_owned(),
            },
            vec![(
                "xmlns".to_owned(),
                "http://www.mozilla.org/newlayout/xml/parsererror.xml".to_owned(),
            )],
        );
        let txt = dom.alloc_slot(NodeKind::Text(msg.to_owned()), Vec::new());
        dom.append_child(err_el, txt);
        dom.append_child(root, err_el);
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn document_and_fragment_prototypes_expose_query_selector_methods() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><span class="hit">a</span><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var docHits = Document.prototype.querySelectorAll.call(document, '.hit');
                var docFirst = Document.prototype.querySelector.call(document, '.hit');
                var frag = document.createDocumentFragment();
                var t = document.createElement('template');
                t.innerHTML = '<b>x</b>';
                frag.appendChild(t);
                var fragHits = DocumentFragment.prototype.querySelectorAll.call(frag, 'template');
                var fragFirst = DocumentFragment.prototype.querySelector.call(frag, 'template');
                document.getElementById('out').textContent = [
                    docHits.length,
                    docFirst && docFirst.textContent,
                    fragHits.length,
                    fragFirst && fragFirst.tagName
                ].join('|');
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval querySelector prototype test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "1|a|1|TEMPLATE");
    }
}
