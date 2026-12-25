//! DOM classification, ancestor lookup, and URL/form helpers for input dispatch.

use url::Url;

use crate::dom::{NO_NODE, NodeSlot, SlabDom};

use super::frame_state::FrameState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditableKind {
    FormControl,
    ContentEditable,
}

fn is_contenteditable_attr(slot: &NodeSlot) -> bool {
    slot.attr("contenteditable").is_some_and(|val| {
        let trimmed = val.trim();
        trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("plaintext-only")
    })
}

pub(super) fn is_interactive_slot(slot: &NodeSlot) -> bool {
    if is_contenteditable_attr(slot) || slot.attr("onclick").is_some() {
        return true;
    }
    slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("a")
            || tag.eq_ignore_ascii_case("button")
            || tag.eq_ignore_ascii_case("input")
            || tag.eq_ignore_ascii_case("textarea")
    })
}

pub(super) fn editable_kind(dom: &SlabDom, slot_index: u32, slot_gen: u32) -> Option<EditableKind> {
    let slot = dom.get_checked(slot_index, slot_gen)?;
    if slot.disabled {
        return None;
    }
    if slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("input") || tag.eq_ignore_ascii_case("textarea")
    }) {
        return Some(EditableKind::FormControl);
    }
    if is_contenteditable_attr(slot) {
        return Some(EditableKind::ContentEditable);
    }
    None
}

pub(super) fn find_editable_ancestor(dom: &SlabDom, start: u32) -> Option<u32> {
    let mut current = start;
    let mut hops = 0usize;
    while current != NO_NODE && hops < 512 {
        let slot = dom.get(current)?;
        if editable_kind(dom, current, slot.generation).is_some() {
            return Some(current);
        }
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    None
}

pub(super) fn find_attr_ancestor(dom: &SlabDom, start: u32, name: &str) -> Option<String> {
    let idx = dom.ancestor_with_attr(start, name)?;
    dom.attr(idx, name)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn interactive_ancestors(dom: &SlabDom, start: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut current = start;
    let mut hops = 0usize;
    while current != NO_NODE && hops < 512 {
        let Some(slot) = dom.get(current) else {
            break;
        };
        if is_interactive_slot(slot) {
            out.push(current);
        }
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    out
}

pub(super) fn shared_interactive_ancestor(dom: &SlabDom, a: u32, b: u32) -> Option<u32> {
    let a_anc = interactive_ancestors(dom, a);
    let b_anc = interactive_ancestors(dom, b);
    a_anc.into_iter().find(|idx| b_anc.contains(idx))
}

pub(super) fn resolve_navigation_url(base_url: &str, raw_href: &str) -> Option<String> {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let resolved = Url::parse(base_url).ok()?.join(trimmed).ok()?;
    matches!(resolved.scheme(), "http" | "https" | "about").then(|| resolved.to_string())
}

pub(super) fn resolve_get_form_action(frame: &FrameState, input_slot: u32) -> Option<String> {
    let form_slot = frame.dom.ancestor_with_tag(input_slot, "form")?;
    let method = frame
        .dom
        .attr(form_slot, "method")
        .unwrap_or("get")
        .trim()
        .to_ascii_lowercase();
    if method != "get" {
        return None;
    }
    let raw_action = frame.dom.attr(form_slot, "action").unwrap_or(&frame.url);
    let mut target = Url::parse(&frame.url).ok()?.join(raw_action.trim()).ok()?;
    if !matches!(target.scheme(), "http" | "https") {
        return None;
    }
    let pairs = collect_get_form_pairs(&frame.dom, form_slot);
    if !pairs.is_empty() {
        target.query_pairs_mut().clear().extend_pairs(pairs);
    }
    Some(target.to_string())
}

fn collect_get_form_pairs(dom: &SlabDom, form_slot: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![form_slot];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"))
            && let Some(name) = slot.attr("name")
            && !name.is_empty()
        {
            let value = slot.value.clone().unwrap_or_default();
            out.push((name.to_owned(), value));
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}
