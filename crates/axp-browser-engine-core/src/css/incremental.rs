//! Incremental subtree CSS restyle reusing cached [`StyleMap`] entries and rule indices.

use std::collections::HashMap;
use std::sync::Arc;

use crate::dom::{NO_NODE, NodeKind, ShadowMode, SlabDom};

use super::at_rules::MediaEnv;
use super::at_rules_ext::ContainerSize;
use super::cascade::{
    CascadeContext, CascadeScratch, compute_container_size, compute_styles_with_state,
    resolve_element_style, text_child_style,
};
use super::rule_index::{CompiledRuleSet, get_or_compile_ruleset};
use super::selector::{SelectorList, parse_selector_list_strict, selector_list_matches};
use super::single_style::build_ancestor_chain;
use super::style_map::{FxHashMap, StyleMap};
use super::types::{ComputedStyle, Display, InteractionState};

/// Incrementally restyle only `dirty_roots` and their descendants in `styles`, reusing
/// existing [`ComputedStyle`] entries for all unaffected elements.
///
/// Falls back to a full restyle when `full_restyle` is set, `styles` is empty, a stylesheet
/// uses `:has(...)`, or a dirty root affects `:root`/`html`/`<style>`/`<link>`.
///
/// Returns `true` if a full restyle was performed, or `false` if only dirty subtrees ran.
pub fn recompute_styles_incremental(
    dom: &SlabDom,
    styles: &mut StyleMap,
    dirty_roots: &[u32],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
) -> bool {
    if full_restyle || styles.is_empty() {
        *styles = compute_styles_with_state(dom, env, cosmetic_selectors, state);
        return true;
    }
    if dirty_roots.is_empty() {
        return false;
    }

    let compiled = get_or_compile_ruleset(dom, env, &[]);
    if compiled.rule_set.invalidation.has_has_pseudo
        || dirty_requires_full_restyle(dom, dirty_roots)
    {
        *styles = compute_styles_with_state(dom, env, cosmetic_selectors, state);
        return true;
    }

    let effective_roots = expand_dirty_roots(dom, dirty_roots, &compiled);
    if effective_roots.is_empty() {
        return false;
    }

    let cosmetic_parsed: Vec<SelectorList> = cosmetic_selectors
        .iter()
        .filter_map(|raw| parse_selector_list_strict(raw).ok())
        .collect();

    let cctx = CascadeContext {
        rules: &compiled.rules,
        rule_set: &compiled.rule_set,
        properties: &compiled.properties,
        state,
        env,
    };
    let mut scratch = CascadeScratch::default();
    scratch.rule_scratch.ensure_len(compiled.rules.len());

    for root_slot in effective_roots {
        if !dom.is_connected(root_slot) {
            continue;
        }
        let Some(slot) = dom.get(root_slot) else {
            continue;
        };
        let parent_slot = if slot.parent != NO_NODE {
            Some(slot.parent)
        } else if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Open)) {
            slot.shadow_host
        } else {
            None
        };
        let parent_style = parent_slot
            .and_then(|p| styles.get(&p))
            .cloned()
            .unwrap_or_default();
        let (parent_props, mut containers) =
            resolve_ancestor_context(dom, parent_slot, &compiled, &cctx, &mut scratch);

        walk_subtree_incremental(
            dom,
            root_slot,
            &parent_style,
            parent_props.as_ref(),
            &cctx,
            &mut containers,
            &mut scratch,
            &cosmetic_parsed,
            styles,
            0,
        );
    }
    false
}

fn dirty_requires_full_restyle(dom: &SlabDom, dirty_roots: &[u32]) -> bool {
    let doc_slot = dom.document_slot();
    for &root in dirty_roots {
        if root == doc_slot {
            return true;
        }
        let Some(slot) = dom.get(root) else {
            continue;
        };
        if slot.parent == doc_slot {
            return true;
        }
        if let Some(tag) = slot.tag()
            && (tag.eq_ignore_ascii_case("style")
                || tag.eq_ignore_ascii_case("link")
                || tag.eq_ignore_ascii_case("html"))
        {
            return true;
        }
        if slot.parent != NO_NODE
            && dom
                .get(slot.parent)
                .and_then(|p| p.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("style"))
        {
            return true;
        }
    }
    false
}

fn expand_dirty_roots(dom: &SlabDom, dirty_roots: &[u32], compiled: &CompiledRuleSet) -> Vec<u32> {
    let mut root_set: FxHashMap<u32, ()> = FxHashMap::default();
    let affects_siblings = compiled.rule_set.invalidation.affects_siblings();

    for &raw_root in dirty_roots {
        let Some(slot) = dom.get(raw_root) else {
            continue;
        };
        root_set.insert(raw_root, ());
        if affects_siblings
            && slot.parent != NO_NODE
            && let Some(parent) = dom.get(slot.parent)
            && !matches!(parent.kind, NodeKind::Document)
        {
            for &sib in &parent.children {
                if dom
                    .get(sib)
                    .is_some_and(|s| matches!(s.kind, NodeKind::Element { .. }))
                {
                    root_set.insert(sib, ());
                }
            }
        }
    }

    let mut roots: Vec<u32> = Vec::with_capacity(root_set.len());
    for &candidate in root_set.keys() {
        if !has_dirty_ancestor(dom, candidate, &root_set) {
            roots.push(candidate);
        }
    }
    roots.sort_unstable();
    roots
}

fn has_dirty_ancestor(dom: &SlabDom, slot_idx: u32, dirty_set: &FxHashMap<u32, ()>) -> bool {
    let Some(mut cur) = dom.get(slot_idx).map(|s| s.parent) else {
        return false;
    };
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        if dirty_set.contains_key(&cur) {
            return true;
        }
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
        steps = steps.saturating_add(1);
    }
    false
}

fn resolve_ancestor_context(
    dom: &SlabDom,
    parent_slot: Option<u32>,
    compiled: &CompiledRuleSet,
    cctx: &CascadeContext<'_>,
    scratch: &mut CascadeScratch,
) -> (Option<Arc<HashMap<String, String>>>, Vec<ContainerSize>) {
    if !compiled.has_custom_props && !compiled.has_container_queries {
        return (None, Vec::new());
    }
    let Some(target_parent) = parent_slot else {
        return (None, Vec::new());
    };
    let Some(chain) = build_ancestor_chain(dom, target_parent) else {
        return (None, Vec::new());
    };

    let mut parent_style = ComputedStyle::default();
    let mut parent_props: Option<Arc<HashMap<String, String>>> = None;
    let mut containers: Vec<ContainerSize> = Vec::new();
    for &slot_idx in &chain {
        let Some(slot) = dom.get(slot_idx) else {
            break;
        };
        match &slot.kind {
            NodeKind::Element { tag } => {
                let (style, own_props) = resolve_element_style(
                    dom,
                    slot,
                    tag,
                    &parent_style,
                    parent_props.as_ref(),
                    cctx,
                    &containers,
                    scratch,
                );
                if style.container_type.is_some() {
                    containers.insert(0, compute_container_size(&style, cctx.env, &containers));
                }
                parent_style = style;
                if let Some(own) = own_props {
                    parent_props = Some(own);
                }
            }
            NodeKind::Document | NodeKind::ShadowRoot(_) => {
                parent_style = ComputedStyle::default();
            }
            NodeKind::Text(_) | NodeKind::Comment(_) => break,
        }
    }
    (parent_props, containers)
}

#[allow(clippy::too_many_arguments)]
fn walk_subtree_incremental(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<HashMap<String, String>>>,
    cctx: &CascadeContext<'_>,
    containers: &mut Vec<ContainerSize>,
    scratch: &mut CascadeScratch,
    cosmetic_parsed: &[SelectorList],
    out: &mut StyleMap,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };

    let (mut style, own_props) = match &slot.kind {
        NodeKind::Document | NodeKind::ShadowRoot(_) => (ComputedStyle::default(), None),
        NodeKind::Comment(_) => return,
        NodeKind::Text(_) => {
            out.insert(slot_idx, text_child_style(parent_style));
            return;
        }
        NodeKind::Element { tag } => resolve_element_style(
            dom,
            slot,
            tag,
            parent_style,
            parent_props,
            cctx,
            containers,
            scratch,
        ),
    };

    if matches!(slot.kind, NodeKind::Element { .. })
        && !cosmetic_parsed.is_empty()
        && cosmetic_parsed
            .iter()
            .any(|list| selector_list_matches(dom, slot_idx, list))
    {
        style.display = Display::None;
    }

    let open_shadow = slot.shadow_root.filter(|&sr_slot| {
        dom.get(sr_slot)
            .is_some_and(|sr| matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open)))
    });
    if slot.children.is_empty() && open_shadow.is_none() {
        out.insert(slot_idx, style);
        return;
    }

    let pushed_container = if style.container_type.is_some() {
        containers.insert(0, compute_container_size(&style, cctx.env, containers));
        true
    } else {
        false
    };

    let child_parent = style.clone();
    out.insert(slot_idx, style);
    let child_props = own_props.as_ref().or(parent_props);
    let next_depth = depth.saturating_add(1);

    for &child in &slot.children {
        walk_subtree_incremental(
            dom,
            child,
            &child_parent,
            child_props,
            cctx,
            containers,
            scratch,
            cosmetic_parsed,
            out,
            next_depth,
        );
    }
    if matches!(slot.kind, NodeKind::Element { .. })
        && let Some(sr_slot) = open_shadow
    {
        walk_subtree_incremental(
            dom,
            sr_slot,
            &child_parent,
            child_props,
            cctx,
            containers,
            scratch,
            cosmetic_parsed,
            out,
            next_depth,
        );
    }

    if pushed_container {
        let _ = containers.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::types::Color;
    use crate::dom::parse_html_chunked;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("slot with id")
            .slot_index
    }

    fn rgb(r: u8, g: u8, b: u8) -> Option<Color> {
        Some(Color { r, g, b, a: 255 })
    }

    #[test]
    fn incremental_restyle_updates_dirty_subtree_and_inherits_custom_props() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                #parent { --fg: #112233; color: var(--fg); }
                .hot { color: #aa0000; }
                .hot .leaf { padding-left: 12px; }
                #other { color: #00aa00; }
            </style></head><body>
                <div id="parent">
                    <div id="sub"><span id="leaf" class="leaf">L</span></div>
                </div>
                <div id="other">O</div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state(&dom, &env, &[], &state);
        dom.clear_style_dirty();

        let sub = find_slot_by_id(&dom, "sub");
        let leaf = find_slot_by_id(&dom, "leaf");
        let other = find_slot_by_id(&dom, "other");
        let other_before = styles.get(&other).cloned();

        dom.get_mut(sub)
            .expect("sub")
            .set_attr("class", "hot".to_owned());
        let (full, roots) = dom.take_style_dirty();
        assert!(!full);
        assert_eq!(roots, vec![sub]);

        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(
            styles.get(&sub).and_then(|s| s.color),
            rgb(0xaa, 0x00, 0x00)
        );
        assert_eq!(
            styles.get(&leaf).and_then(|s| s.color),
            rgb(0xaa, 0x00, 0x00)
        );
        assert_eq!(styles.get(&leaf).map(|s| s.padding.left), Some(12.0));
        assert_eq!(styles.get(&other).cloned(), other_before);

        // Mutate inline style on leaf and verify incremental update.
        dom.get_mut(leaf)
            .expect("leaf")
            .set_attr("style", "padding-right: 9px".to_owned());
        let (full, roots) = dom.take_style_dirty();
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(styles.get(&leaf).map(|s| s.padding.right), Some(9.0));
    }

    #[test]
    fn incremental_restyle_updates_siblings_for_sibling_combinator() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                .on + .next { color: #ff0000; }
                .on ~ .later { padding-top: 6px; }
                #unrelated { color: #0000ff; }
            </style></head><body>
                <div id="list">
                    <div id="a">A</div>
                    <div id="b" class="next">B</div>
                    <div id="c" class="later">C</div>
                </div>
                <div id="unrelated">U</div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state(&dom, &env, &[], &state);
        dom.clear_style_dirty();

        let a = find_slot_by_id(&dom, "a");
        let b = find_slot_by_id(&dom, "b");
        let c = find_slot_by_id(&dom, "c");
        let unrelated = find_slot_by_id(&dom, "unrelated");

        dom.get_mut(a)
            .expect("a")
            .set_attr("class", "on".to_owned());
        let (full, roots) = dom.take_style_dirty();
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(styles.get(&b).and_then(|s| s.color), rgb(0xff, 0x00, 0x00));
        assert_eq!(styles.get(&c).map(|s| s.padding.top), Some(6.0));
        assert_eq!(
            styles.get(&unrelated).and_then(|s| s.color),
            rgb(0x00, 0x00, 0xff)
        );
    }

    #[test]
    fn stylesheet_mutation_triggers_full_restyle() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style id="st">#x { color: #111111; }</style></head>
            <body><div id="x">X</div></body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state(&dom, &env, &[], &state);
        dom.clear_style_dirty();

        let style_slot = find_slot_by_id(&dom, "st");
        let text_slot = dom.get(style_slot).expect("style").children[0];
        if let NodeKind::Text(ref mut css) = dom.get_mut(text_slot).expect("text").kind {
            *css = "#x { color: #990099; }".to_owned();
        }
        let (full, roots) = dom.take_style_dirty();
        assert!(full);
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(did_full);
        let x = find_slot_by_id(&dom, "x");
        assert_eq!(styles.get(&x).and_then(|s| s.color), rgb(0x99, 0x00, 0x99));
    }
}
