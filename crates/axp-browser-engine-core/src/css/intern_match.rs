//! Pre-interned CSS selector matcher comparing `CssAtom` (`u32`) IDs.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

use super::intern::{
    CssInterner, ElementAtomCache, InternedCompound, InternedPseudoClass, InternedRelativeSelector,
    InternedSelector,
};
use super::selector::{Combinator, MAX_SELECTOR_DEPTH};
use super::selector_match::{
    attr_matches, has_parent_element_or_shadow_root, is_checked_element, is_disabled_form_control,
    is_form_control, is_same_or_ancestor, match_nth_pseudo, matches_lang, next_element_sibling,
    next_matching_type_sibling, parent_element_slot, prev_element_sibling,
    prev_matching_type_sibling, take_step,
};
use super::types::InteractionState;

const MAX_MATCH_STEPS: usize = 4_096;

/// Match a pre-interned [`InternedSelector`] against `slot_idx` using `u32` ID comparisons.
#[allow(clippy::too_many_arguments)]
pub(super) fn selector_matches_slot_indexed(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
) -> bool {
    let mut remaining_steps = MAX_MATCH_STEPS;
    selector_matches_indexed_at_depth(
        dom,
        slot_idx,
        selector,
        interner,
        atom_cache,
        state,
        0,
        &mut remaining_steps,
    )
}

#[allow(clippy::too_many_arguments)]
fn selector_matches_indexed_at_depth(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH
        || (depth > 0 && selector.is_after_pseudo)
        || !take_step(remaining_steps)
    {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    compound_matches_indexed(
        dom,
        slot,
        &selector.subject,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
    ) && match_links_indexed(
        dom,
        slot_idx,
        &selector.links,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
    )
}

#[allow(clippy::too_many_arguments)]
fn match_links_indexed(
    dom: &SlabDom,
    current_slot: u32,
    links: &[(Combinator, InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if !take_step(remaining_steps) {
        return false;
    }
    let Some(((combinator, compound), rest)) = links.split_first() else {
        return true;
    };
    let step_fn = match combinator {
        Combinator::Descendant | Combinator::Child => parent_element_slot,
        Combinator::NextSibling | Combinator::SubsequentSibling => prev_element_sibling,
    };
    if matches!(combinator, Combinator::Child | Combinator::NextSibling) {
        let Some(adj_idx) = step_fn(dom, current_slot) else {
            return false;
        };
        return dom.get(adj_idx).is_some_and(|adj_slot| {
            compound_matches_indexed(
                dom,
                adj_slot,
                compound,
                interner,
                atom_cache,
                state,
                depth,
                remaining_steps,
            ) && match_links_indexed(
                dom,
                adj_idx,
                rest,
                interner,
                atom_cache,
                state,
                depth,
                remaining_steps,
            )
        });
    }
    let mut cur = step_fn(dom, current_slot);
    while let Some(cur_idx) = cur {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(cur_slot) = dom.get(cur_idx) else {
            return false;
        };
        if compound_matches_indexed(
            dom,
            cur_slot,
            compound,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
        ) && match_links_indexed(
            dom,
            cur_idx,
            rest,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
        ) {
            return true;
        }
        cur = step_fn(dom, cur_idx);
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn compound_matches_indexed(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &InternedCompound,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if compound.never_match || !slot.is_real_element() {
        return false;
    }
    let need_atoms =
        compound.tag.is_some() || compound.id.is_some() || !compound.classes.is_empty();
    if need_atoms {
        let (el_tag, el_id, el_classes) = atom_cache.get_or_intern(slot, interner);
        if let Some(want_tag) = compound.tag
            && el_tag != Some(want_tag)
        {
            return false;
        }
        if let Some(want_id) = compound.id
            && el_id != Some(want_id)
        {
            return false;
        }
        for want_cls in &compound.classes {
            if !el_classes.contains(want_cls) {
                return false;
            }
        }
    }
    for attr in &compound.attrs {
        if !attr_matches(slot, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        if !pseudo_matches_indexed(
            dom,
            slot,
            pseudo,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
        ) {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn pseudo_matches_indexed(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &InternedPseudoClass,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    match pseudo {
        InternedPseudoClass::Is(list) | InternedPseudoClass::Where(list) => {
            list.iter().any(|sel| {
                selector_matches_indexed_at_depth(
                    dom,
                    slot.slot_index,
                    sel,
                    interner,
                    atom_cache,
                    state,
                    depth + 1,
                    remaining_steps,
                )
            })
        }
        InternedPseudoClass::Not(list) => !list.iter().any(|sel| {
            selector_matches_indexed_at_depth(
                dom,
                slot.slot_index,
                sel,
                interner,
                atom_cache,
                state,
                depth + 1,
                remaining_steps,
            )
        }),
        InternedPseudoClass::Has(rel_list) => rel_list.iter().any(|rel| {
            matches_has_indexed(
                dom,
                slot.slot_index,
                rel,
                interner,
                atom_cache,
                state,
                depth + 1,
                remaining_steps,
            )
        }),
        other => simple_pseudo_matches(dom, slot, other, state),
    }
}

fn simple_pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &InternedPseudoClass,
    state: &InteractionState,
) -> bool {
    match pseudo {
        InternedPseudoClass::Root | InternedPseudoClass::Scope => {
            slot.is_real_element()
                && slot.parent != NO_NODE
                && dom
                    .get(slot.parent)
                    .is_some_and(|p| matches!(p.kind, NodeKind::Document))
        }
        InternedPseudoClass::FirstChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::LastChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::OnlyChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::FirstOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::LastOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::OnlyOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
                && next_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::Empty => slot.children.iter().all(|&child_idx| {
            let Some(child) = dom.get(child_idx) else {
                return true;
            };
            match &child.kind {
                NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => true,
                NodeKind::Element { tag } if tag.starts_with('#') => true,
                NodeKind::Text(t) | NodeKind::CDataSection(t) => t.is_empty(),
                NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => false,
            }
        }),
        InternedPseudoClass::NthChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, false),
        InternedPseudoClass::NthLastChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, false),
        InternedPseudoClass::NthOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, true),
        InternedPseudoClass::NthLastOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, true),
        InternedPseudoClass::Lang(target) => matches_lang(dom, slot, target),
        InternedPseudoClass::Enabled => {
            is_form_control(slot) && !is_disabled_form_control(dom, slot)
        }
        InternedPseudoClass::Disabled => {
            is_form_control(slot) && is_disabled_form_control(dom, slot)
        }
        InternedPseudoClass::Indeterminate => {
            slot.tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("progress"))
                && slot.attr("value").is_none()
        }
        InternedPseudoClass::Hover => is_same_or_ancestor(dom, state.hovered_slot, slot.slot_index),
        InternedPseudoClass::Focus => state.focused_slot == Some(slot.slot_index),
        InternedPseudoClass::Active => is_same_or_ancestor(dom, state.active_slot, slot.slot_index),
        InternedPseudoClass::Checked => is_checked_element(slot),
        InternedPseudoClass::PlaceholderShown => super::selector::is_placeholder_shown(dom, slot),
        InternedPseudoClass::PopoverOpen => slot.popover_open,
        InternedPseudoClass::Is(_)
        | InternedPseudoClass::Where(_)
        | InternedPseudoClass::Not(_)
        | InternedPseudoClass::Has(_) => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn matches_has_indexed(
    dom: &SlabDom,
    anchor_slot: u32,
    rel: &InternedRelativeSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH || !take_step(remaining_steps) {
        return false;
    }
    let Some(anchor) = dom.get(anchor_slot) else {
        return false;
    };
    match rel.leading_combinator {
        Combinator::Child => anchor.children.iter().any(|&child_idx| {
            dom.get(child_idx).is_some_and(NodeSlot::is_real_element)
                && selector_matches_indexed_at_depth(
                    dom,
                    child_idx,
                    &rel.selector,
                    interner,
                    atom_cache,
                    state,
                    depth,
                    remaining_steps,
                )
        }),
        Combinator::Descendant => has_descendant_indexed(
            dom,
            anchor_slot,
            &rel.selector,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
        ),
        Combinator::NextSibling => next_element_sibling(dom, anchor_slot).is_some_and(|sib| {
            selector_matches_indexed_at_depth(
                dom,
                sib,
                &rel.selector,
                interner,
                atom_cache,
                state,
                depth,
                remaining_steps,
            )
        }),
        Combinator::SubsequentSibling => {
            let mut cur = next_element_sibling(dom, anchor_slot);
            while let Some(sib) = cur {
                if !take_step(remaining_steps) {
                    return false;
                }
                if selector_matches_indexed_at_depth(
                    dom,
                    sib,
                    &rel.selector,
                    interner,
                    atom_cache,
                    state,
                    depth,
                    remaining_steps,
                ) {
                    return true;
                }
                cur = next_element_sibling(dom, sib);
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn has_descendant_indexed(
    dom: &SlabDom,
    parent_slot: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    let Some(parent) = dom.get(parent_slot) else {
        return false;
    };
    let mut stack: Vec<u32> = parent.children.iter().rev().copied().collect();
    while let Some(cur) = stack.pop() {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(slot) = dom.get(cur) else {
            continue;
        };
        if slot.is_real_element()
            && selector_matches_indexed_at_depth(
                dom,
                cur,
                selector,
                interner,
                atom_cache,
                state,
                depth,
                remaining_steps,
            )
        {
            return true;
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    false
}
