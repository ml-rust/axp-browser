//! Fast-path parser for balanced ASCII HTML fragments without entities,
//! comments, or processing instructions.

use crate::dom::{NO_NODE, NodeKind, SlabDom};

const MAX_SIMPLE_HTML_BYTES: usize = 65_536;
const MAX_SIMPLE_HTML_DEPTH: usize = 128;

enum SimpleNode<'a> {
    Element {
        tag: &'static str,
        attrs: Vec<(String, &'a str)>,
        children: Vec<usize>,
    },
    Text(&'a str),
}

fn classify_safe_tag(raw: &str) -> Option<(&'static str, bool)> {
    const VOID_TAGS: &[&str] = &["input", "br", "hr", "img"];
    const CONTAINER_TAGS: &[&str] = &[
        "div", "span", "li", "ul", "ol", "label", "button", "a", "p", "header", "footer",
        "section", "main", "nav", "article", "aside", "h1", "h2", "h3", "h4", "h5", "h6", "strong",
        "em", "b", "i", "small", "code", "pre",
    ];
    for &tag in VOID_TAGS {
        if raw.eq_ignore_ascii_case(tag) {
            return Some((tag, true));
        }
    }
    for &tag in CONTAINER_TAGS {
        if raw.eq_ignore_ascii_case(tag) {
            return Some((tag, false));
        }
    }
    None
}

pub(crate) fn is_safe_fragment_context(context_tag: &str) -> bool {
    if context_tag.eq_ignore_ascii_case("body") || context_tag.eq_ignore_ascii_case("form") {
        return true;
    }
    matches!(classify_safe_tag(context_tag), Some((_, false)))
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "div"
            | "p"
            | "ul"
            | "ol"
            | "li"
            | "header"
            | "footer"
            | "section"
            | "main"
            | "nav"
            | "article"
            | "aside"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "hr"
    )
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn node_tag<'a>(nodes: &'a [SimpleNode<'_>], idx: usize) -> Option<&'a str> {
    match nodes.get(idx)? {
        SimpleNode::Element { tag, .. } => Some(tag),
        SimpleNode::Text(_) => None,
    }
}

fn would_auto_close(open_stack: &[usize], nodes: &[SimpleNode<'_>], new_tag: &str) -> bool {
    if matches!(new_tag, "a" | "button") {
        return open_stack
            .iter()
            .any(|&idx| node_tag(nodes, idx) == Some(new_tag));
    }
    if new_tag == "li" {
        for &idx in open_stack.iter().rev() {
            match node_tag(nodes, idx) {
                Some("li") => return true,
                Some("ul" | "ol") => return false,
                _ => {}
            }
        }
        return false;
    }
    let Some(&top) = open_stack.last() else {
        return false;
    };
    let top_tag = node_tag(nodes, top);
    if top_tag == Some("p") && is_block_tag(new_tag) {
        return true;
    }
    is_heading_tag(new_tag) && top_tag.is_some_and(is_heading_tag)
}

fn skip_ascii_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\x0c') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
}

fn parse_attr_name(bytes: &[u8], html: &str, pos: &mut usize) -> Option<String> {
    let start = *pos;
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b':') {
        return None;
    }
    *pos = pos.saturating_add(1);
    while let Some(&b) = bytes.get(*pos) {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
    let raw = html.get(start..*pos)?;
    if raw.bytes().any(|b| b.is_ascii_uppercase()) {
        Some(raw.to_ascii_lowercase())
    } else {
        Some(raw.to_owned())
    }
}

fn parse_simple_attrs<'a>(
    bytes: &[u8],
    html: &'a str,
    pos: &mut usize,
) -> Option<(Vec<(String, &'a str)>, bool)> {
    let mut attrs: Vec<(String, &'a str)> = Vec::new();
    loop {
        skip_ascii_ws(bytes, pos);
        let b = *bytes.get(*pos)?;
        if b == b'>' {
            *pos = pos.saturating_add(1);
            return Some((attrs, false));
        }
        if b == b'/' {
            if bytes.get(pos.saturating_add(1)) == Some(&b'>') {
                *pos = pos.saturating_add(2);
                return Some((attrs, true));
            }
            return None;
        }
        let name = parse_attr_name(bytes, html, pos)?;
        if attrs.iter().any(|(k, _)| k == &name) {
            return None;
        }
        skip_ascii_ws(bytes, pos);
        let value = if bytes.get(*pos) == Some(&b'=') {
            *pos = pos.saturating_add(1);
            skip_ascii_ws(bytes, pos);
            let quote = *bytes.get(*pos)?;
            if quote != b'"' && quote != b'\'' {
                return None;
            }
            *pos = pos.saturating_add(1);
            let val_start = *pos;
            while let Some(&vb) = bytes.get(*pos) {
                if vb == quote {
                    break;
                }
                *pos = pos.saturating_add(1);
            }
            let val = html.get(val_start..*pos)?;
            if bytes.get(*pos) != Some(&quote) {
                return None;
            }
            *pos = pos.saturating_add(1);
            if !matches!(
                bytes.get(*pos),
                Some(b' ' | b'\t' | b'\n' | b'\x0c' | b'>' | b'/')
            ) {
                return None;
            }
            val
        } else {
            ""
        };
        attrs.push((name, value));
    }
}

fn push_simple_child(
    nodes: &mut [SimpleNode<'_>],
    open_stack: &[usize],
    roots: &mut Vec<usize>,
    child_idx: usize,
) {
    if let Some(&parent_idx) = open_stack.last()
        && let Some(SimpleNode::Element { children, .. }) = nodes.get_mut(parent_idx)
    {
        children.push(child_idx);
    } else {
        roots.push(child_idx);
    }
}

fn parse_tag_name_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while let Some(&b) = bytes.get(end) {
        if b.is_ascii_alphanumeric() {
            end = end.saturating_add(1);
        } else {
            break;
        }
    }
    end
}

fn parse_simple_close_tag(
    bytes: &[u8],
    html: &str,
    pos: &mut usize,
    nodes: &[SimpleNode<'_>],
    open_stack: &mut Vec<usize>,
) -> Option<()> {
    *pos = pos.saturating_add(2);
    let name_start = *pos;
    let name_end = parse_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let raw_name = html.get(name_start..name_end)?;
    *pos = name_end;
    skip_ascii_ws(bytes, pos);
    if bytes.get(*pos) != Some(&b'>') {
        return None;
    }
    *pos = pos.saturating_add(1);
    let top_idx = open_stack.pop()?;
    let top_tag = node_tag(nodes, top_idx)?;
    if !raw_name.eq_ignore_ascii_case(top_tag) {
        return None;
    }
    Some(())
}

fn parse_simple_open_tag<'a>(
    bytes: &[u8],
    html: &'a str,
    pos: &mut usize,
    nodes: &mut Vec<SimpleNode<'a>>,
    open_stack: &mut Vec<usize>,
    roots: &mut Vec<usize>,
) -> Option<()> {
    let name_start = pos.saturating_add(1);
    let name_end = parse_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let raw_name = html.get(name_start..name_end)?;
    let (tag, is_void) = classify_safe_tag(raw_name)?;
    *pos = name_end;
    let next_b = *bytes.get(*pos)?;
    if !(matches!(next_b, b' ' | b'\t' | b'\n' | b'\x0c' | b'>' | b'/')) {
        return None;
    }
    if would_auto_close(open_stack, nodes, tag) {
        return None;
    }
    let (attrs, self_closing) = parse_simple_attrs(bytes, html, pos)?;
    if self_closing && !is_void {
        return None;
    }
    if tag == "pre" && bytes.get(*pos) == Some(&b'\n') {
        return None;
    }
    if !is_void && open_stack.len() >= MAX_SIMPLE_HTML_DEPTH {
        return None;
    }
    let node_idx = nodes.len();
    nodes.push(SimpleNode::Element {
        tag,
        attrs,
        children: Vec::new(),
    });
    push_simple_child(nodes, open_stack, roots, node_idx);
    if !is_void {
        open_stack.push(node_idx);
    }
    Some(())
}

fn materialize_simple_nodes(
    dom: &mut SlabDom,
    nodes: &[SimpleNode<'_>],
    roots: &[usize],
    parent_slot: u32,
) -> Vec<u32> {
    let mut slot_map = Vec::with_capacity(nodes.len());
    for node in nodes {
        let slot = match node {
            SimpleNode::Element { tag, attrs, .. } => {
                let owned_attrs = attrs
                    .iter()
                    .map(|(k, v)| (k.clone(), (*v).to_owned()))
                    .collect();
                dom.alloc_slot(
                    NodeKind::Element {
                        tag: (*tag).to_owned(),
                    },
                    owned_attrs,
                )
            }
            SimpleNode::Text(text) => {
                dom.alloc_slot(NodeKind::Text((*text).to_owned()), Vec::new())
            }
        };
        slot_map.push(slot);
    }
    for (idx, node) in nodes.iter().enumerate() {
        if let SimpleNode::Element { children, .. } = node
            && let Some(&parent) = slot_map.get(idx)
        {
            for &child_idx in children {
                if let Some(&child_slot) = slot_map.get(child_idx) {
                    dom.append_child(parent, child_slot);
                }
            }
        }
    }
    let mut top_slots = Vec::with_capacity(roots.len());
    for &root_idx in roots {
        if let Some(&root_slot) = slot_map.get(root_idx) {
            if parent_slot != NO_NODE {
                dom.append_child(parent_slot, root_slot);
            }
            top_slots.push(root_slot);
        }
    }
    top_slots
}

/// Fast path for balanced ASCII HTML fragments without entities, comments, or
/// processing instructions.
///
/// Validates the entire fragment into a temporary arena before mutating `dom`.
/// Returns `None` on any bailout so the caller falls through to `html5ever`.
pub(crate) fn try_parse_simple_html_fragment(
    dom: &mut SlabDom,
    parent_slot: u32,
    html: &str,
) -> Option<Vec<u32>> {
    if html.len() > MAX_SIMPLE_HTML_BYTES
        || html.contains('&')
        || html.contains("<!")
        || html.contains("<?")
        || html.bytes().any(|b| b == b'\0' || b == b'\r')
    {
        return None;
    }
    let bytes = html.as_bytes();
    let mut nodes: Vec<SimpleNode<'_>> = Vec::new();
    let mut open_stack: Vec<usize> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if bytes.get(pos) == Some(&b'<') {
            if bytes.get(pos.saturating_add(1)) == Some(&b'/') {
                parse_simple_close_tag(bytes, html, &mut pos, &nodes, &mut open_stack)?;
            } else {
                parse_simple_open_tag(
                    bytes,
                    html,
                    &mut pos,
                    &mut nodes,
                    &mut open_stack,
                    &mut roots,
                )?;
            }
        } else {
            let text_start = pos;
            while pos < bytes.len() && bytes.get(pos) != Some(&b'<') {
                pos = pos.saturating_add(1);
            }
            let text = html.get(text_start..pos)?;
            let idx = nodes.len();
            nodes.push(SimpleNode::Text(text));
            push_simple_child(&mut nodes, &open_stack, &mut roots, idx);
        }
    }
    if !open_stack.is_empty() {
        return None;
    }
    Some(materialize_simple_nodes(dom, &nodes, &roots, parent_slot))
}
