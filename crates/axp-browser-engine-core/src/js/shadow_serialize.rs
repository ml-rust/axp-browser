//! HTML serialization helpers for `ShadowRoot.prototype.innerHTML`.

use crate::dom::{NodeKind, NodeSlot, SlabDom};

const MAX_SHADOW_FRAGMENT_DEPTH: usize = 64;
const MAX_TRAVERSAL_NODES: usize = 4_096;

enum SerializeStep<'a> {
    Node(u32, usize),
    CloseTag(&'a str),
}

/// Serialize the children of `parent` into an HTML string, capped at `max_bytes`.
pub(super) fn serialize_children_html(dom: &SlabDom, parent: u32, max_bytes: usize) -> String {
    let mut out = String::new();
    let Some(root) = dom.get(parent) else {
        return out;
    };
    let mut stack: Vec<SerializeStep<'_>> = root
        .children
        .iter()
        .rev()
        .map(|&child| SerializeStep::Node(child, 1))
        .collect();
    let mut visited = 0usize;

    while let Some(step) = stack.pop() {
        if out.len() >= max_bytes {
            break;
        }
        match step {
            SerializeStep::CloseTag(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            SerializeStep::Node(idx, depth) => {
                if visited >= MAX_TRAVERSAL_NODES || depth > MAX_SHADOW_FRAGMENT_DEPTH {
                    continue;
                }
                let Some(node) = dom.get(idx) else {
                    continue;
                };
                visited = visited.saturating_add(1);
                serialize_node(node, depth, &mut out, &mut stack);
            }
        }
    }
    out
}

fn serialize_node<'a>(
    node: &'a NodeSlot,
    depth: usize,
    out: &mut String,
    stack: &mut Vec<SerializeStep<'a>>,
) {
    match &node.kind {
        NodeKind::Text(text) => push_escaped_text(out, text),
        NodeKind::CDataSection(text) => {
            out.push_str("<![CDATA[");
            out.push_str(text);
            out.push_str("]]>");
        }
        NodeKind::Comment(comment) => {
            out.push_str("<!--");
            out.push_str(comment);
            out.push_str("-->");
        }
        NodeKind::ProcessingInstruction { target, data } => {
            out.push_str("<?");
            out.push_str(target);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
        NodeKind::Element { tag } => {
            write_open_tag(out, tag, &node.attrs);
            if !is_void_html_element(tag) {
                stack.push(SerializeStep::CloseTag(tag.as_str()));
                let next_depth = depth.saturating_add(1);
                for &child in node.children.iter().rev() {
                    stack.push(SerializeStep::Node(child, next_depth));
                }
            }
        }
        NodeKind::Document | NodeKind::ShadowRoot(_) => {}
    }
}

fn write_open_tag(out: &mut String, tag: &str, attrs: &[(String, String)]) {
    out.push('<');
    out.push_str(tag);
    for (name, val) in attrs {
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        push_escaped_attr(out, val);
        out.push('"');
    }
    out.push('>');
}

fn push_escaped_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn push_escaped_attr(out: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn is_void_html_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}
