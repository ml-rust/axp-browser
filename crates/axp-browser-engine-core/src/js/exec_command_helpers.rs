//! Command classification, range/boundary helpers, and ancestor queries for `execCommand`.

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::RangeInner;
use crate::js::element::ElementHandle;

const MAX_ANCESTOR_HOPS: usize = 256;
pub(super) const MAX_DELETE_STEPS: usize = 65_536;

pub(super) fn is_supported_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        "inserttext"
            | "insertlinebreak"
            | "delete"
            | "forwarddelete"
            | "bold"
            | "italic"
            | "underline"
            | "formatblock"
            | "selectall"
    )
}

pub(super) fn is_inline_format_cmd(cmd: &str) -> Option<(&'static str, &'static [&'static str])> {
    match cmd {
        "bold" => Some(("b", &["b", "strong"])),
        "italic" => Some(("i", &["i", "em"])),
        "underline" => Some(("u", &["u"])),
        _ => None,
    }
}

pub(super) fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "div" | "blockquote" | "pre" | "address"
    )
}

pub(super) fn is_contenteditable_slot(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .and_then(|n| n.attr("contenteditable"))
        .is_some_and(|v| {
            let t = v.trim();
            t.is_empty()
                || t.eq_ignore_ascii_case("true")
                || t.eq_ignore_ascii_case("plaintext-only")
        })
}

pub(super) fn make_handle(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Option<ElementHandle> {
    Some(ElementHandle {
        slot,
        generation: dom.get(slot)?.generation,
        doc_id,
    })
}

pub(super) fn collapsed_range(handle: ElementHandle, offset: usize) -> RangeInner {
    let doc_id = handle.doc_id;
    RangeInner {
        start_container: Some(handle.clone()),
        start_offset: offset,
        end_container: Some(handle),
        end_offset: offset,
        doc_id,
    }
}

pub(super) fn node_max_offset(dom: &SlabDom, slot: u32) -> usize {
    match dom.get(slot).map(|n| &n.kind) {
        Some(
            NodeKind::Text(t)
            | NodeKind::Comment(t)
            | NodeKind::CDataSection(t)
            | NodeKind::ProcessingInstruction { data: t, .. },
        ) => t.encode_utf16().count(),
        Some(NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_)) => {
            dom.get(slot).map_or(0, |n| n.children.len())
        }
        None => 0,
    }
}

pub(super) fn is_range_collapsed(r: &RangeInner) -> bool {
    match (&r.start_container, &r.end_container) {
        (Some(s), Some(e)) => s == e && r.start_offset == r.end_offset,
        _ => true,
    }
}

pub(super) fn find_contenteditable_ancestor(dom: &SlabDom, start: u32) -> Option<u32> {
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == NO_NODE {
            break;
        }
        if is_contenteditable_slot(dom, cur) {
            return Some(cur);
        }
        cur = dom.get(cur)?.parent;
    }
    None
}

pub(super) fn find_format_ancestor(dom: &SlabDom, start: u32, tags: &[&str]) -> Option<u32> {
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == NO_NODE {
            break;
        }
        let slot = dom.get(cur)?;
        if let Some(tag) = slot.tag()
            && tags.iter().any(|t| tag.eq_ignore_ascii_case(t))
        {
            return Some(cur);
        }
        if is_contenteditable_slot(dom, cur) {
            break;
        }
        cur = slot.parent;
    }
    None
}

pub(super) fn find_block_ancestor(dom: &SlabDom, start: u32) -> Option<u32> {
    let mut cur = start;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == NO_NODE {
            break;
        }
        let slot = dom.get(cur)?;
        if is_contenteditable_slot(dom, cur) {
            return None;
        }
        if let Some(tag) = slot.tag()
            && is_block_tag(&tag.to_ascii_lowercase())
        {
            return Some(cur);
        }
        cur = slot.parent;
    }
    None
}

pub(super) fn next_node_in_tree(dom: &SlabDom, slot: u32) -> Option<u32> {
    if let Some(&first) = dom.get(slot)?.children.first() {
        return Some(first);
    }
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let parent = dom.get(cur)?.parent;
        if parent == NO_NODE {
            return None;
        }
        let pnode = dom.get(parent)?;
        let pos = pnode.children.iter().position(|&c| c == cur)?;
        if let Some(&sib) = pnode.children.get(pos + 1) {
            return Some(sib);
        }
        cur = parent;
    }
    None
}

pub(super) fn boundary_first_node(dom: &SlabDom, slot: u32, offset: usize) -> Option<u32> {
    let node = dom.get(slot)?;
    if matches!(node.kind, NodeKind::Text(_) | NodeKind::Comment(_)) {
        return Some(slot);
    }
    if let Some(&child) = node.children.get(offset) {
        return Some(child);
    }
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let parent = dom.get(cur)?.parent;
        if parent == NO_NODE {
            return None;
        }
        let pnode = dom.get(parent)?;
        let pos = pnode.children.iter().position(|&c| c == cur)?;
        if let Some(&sib) = pnode.children.get(pos + 1) {
            return Some(sib);
        }
        cur = parent;
    }
    None
}
