//! Targeted `O(depth)` single-element CSS cascade and reusable compiled stylesheet state.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use crate::dom::{NO_NODE, NodeKind, ShadowMode, SlabDom};

use super::at_rules::{LayerRegistry, MediaEnv};
use super::at_rules_ext::ContainerSize;
use super::cascade::{
    CascadeContext, CascadeScratch, compute_container_size, resolve_element_style, text_child_style,
};
use super::property_registry::PropertyRegistry;
use super::rule_index::{RuleSet, media_env_key, merge_parsed_sheet, parse_stylesheet_cached};
use super::types::{ComputedStyle, InteractionState, StyleRule};

const MAX_CASCADE_DEPTH: usize = 256;

/// Pre-compiled stylesheet rules, bucketed selector index, and `@property` registry for
/// `O(depth)` single-element style resolution without walking the full DOM.
pub struct CompiledStylesheet {
    rules: Vec<StyleRule>,
    rule_set: RuleSet,
    properties: PropertyRegistry,
    env: MediaEnv,
}

/// Resolved computed style paired with optional inherited/declared CSS custom properties.
pub type ResolvedElementStyle = (ComputedStyle, Option<Arc<HashMap<String, String>>>);

impl CompiledStylesheet {
    /// Compile all connected `<style>` elements in `dom` plus `extra_css` against `env`.
    ///
    /// Reuses the thread-local stylesheet parse cache (`SHEET_CACHE`) per stylesheet.
    #[must_use]
    pub fn compile(dom: &SlabDom, env: &MediaEnv, extra_css: &[&str]) -> Self {
        let mut rules = Vec::new();
        let mut layers = LayerRegistry::default();
        let mut properties = PropertyRegistry::new();
        let mut next_order = 0usize;
        let env_key = media_env_key(env);
        let style_texts = collect_style_texts_fast(dom);

        for css in style_texts
            .iter()
            .map(String::as_str)
            .chain(extra_css.iter().copied())
        {
            let sheet = parse_stylesheet_cached(css, env, env_key);
            merge_parsed_sheet(
                &sheet,
                &mut layers,
                &mut properties,
                None,
                &mut rules,
                &mut next_order,
            );
        }

        let rule_set = RuleSet::from_rules(&rules);
        Self {
            rules,
            rule_set,
            properties,
            env: *env,
        }
    }

    /// Resolve the cascaded [`ComputedStyle`] and effective CSS custom properties (`--*`)
    /// for `target_slot` by cascading only its ancestor chain (`O(depth)`).
    ///
    /// Returns `None` if `target_slot` is not live, detached, inside a closed shadow root,
    /// a comment node, or deeper than the cascade depth limit (`256`).
    #[must_use]
    pub fn resolve_element_with_custom_props(
        &self,
        dom: &SlabDom,
        target_slot: u32,
        state: &InteractionState,
    ) -> Option<ResolvedElementStyle> {
        let chain = build_ancestor_chain(dom, target_slot)?;
        let cctx = CascadeContext {
            rules: &self.rules,
            rule_set: &self.rule_set,
            properties: &self.properties,
            state,
            env: &self.env,
        };
        let mut parent_style = ComputedStyle::default();
        let mut parent_props: Option<Arc<HashMap<String, String>>> = None;
        let mut containers: Vec<ContainerSize> = Vec::new();
        let mut scratch = CascadeScratch::default();
        scratch.rule_scratch.ensure_len(self.rules.len());

        let last_idx = chain.len().checked_sub(1)?;
        for (idx, &slot_idx) in chain.iter().enumerate() {
            let is_target = idx == last_idx;
            let slot = dom.get(slot_idx)?;
            match &slot.kind {
                NodeKind::Comment(_) => return None,
                NodeKind::Text(_) => {
                    return is_target.then(|| (text_child_style(&parent_style), parent_props));
                }
                NodeKind::Document | NodeKind::ShadowRoot(_) => {
                    let style = ComputedStyle::default();
                    if is_target {
                        return Some((style, parent_props));
                    }
                    parent_style = style;
                }
                NodeKind::Element { tag } => {
                    let (style, own_props) = resolve_element_style(
                        dom,
                        slot,
                        tag,
                        &parent_style,
                        parent_props.as_ref(),
                        &cctx,
                        &containers,
                        &mut scratch,
                    );
                    let next_props = own_props.or(parent_props);
                    if is_target {
                        return Some((style, next_props));
                    }
                    if style.container_type.is_some() {
                        containers.insert(0, compute_container_size(&style, cctx.env, &containers));
                    }
                    parent_style = style;
                    parent_props = next_props;
                }
            }
        }
        None
    }

    /// Resolve the cascaded [`ComputedStyle`] for `target_slot` (`O(depth)`).
    #[must_use]
    pub fn resolve_element(
        &self,
        dom: &SlabDom,
        target_slot: u32,
        state: &InteractionState,
    ) -> Option<ComputedStyle> {
        self.resolve_element_with_custom_props(dom, target_slot, state)
            .map(|(style, _)| style)
    }
}

/// Compute the cascaded [`ComputedStyle`] for a single `target_slot` against `env`
/// and `extra_css` by resolving only its ancestor chain (`O(depth)`).
///
/// Produces bit-for-bit identical output to
/// `compute_styles_with_media_and_extra` for `target_slot`.
#[must_use]
pub fn compute_single_element_style(
    dom: &SlabDom,
    target_slot: u32,
    env: &MediaEnv,
    extra_css: &[&str],
) -> Option<ComputedStyle> {
    let compiled = CompiledStylesheet::compile(dom, env, extra_css);
    compiled.resolve_element(dom, target_slot, &InteractionState::default())
}

/// Collect connected `<style>` element text contents in document order in `O(S * depth)`
/// time using [`SlabDom::style_slots`].
pub(super) fn collect_style_texts_fast(dom: &SlabDom) -> Vec<String> {
    let style_slots = dom.style_slots();
    if style_slots.is_empty() {
        return Vec::new();
    }
    let doc_slot = dom.document_slot();
    if style_slots.len() == 1 {
        let slot_idx = style_slots[0];
        return if connected_style_chain(dom, doc_slot, slot_idx).is_some() {
            vec![dom.text_content(slot_idx)]
        } else {
            Vec::new()
        };
    }

    let mut connected: Vec<(Vec<u32>, u32)> = Vec::with_capacity(style_slots.len());
    for &slot_idx in style_slots {
        if let Some(chain) = connected_style_chain(dom, doc_slot, slot_idx) {
            connected.push((chain, slot_idx));
        }
    }
    if connected.len() > 1 {
        connected.sort_by(|(a, _), (b, _)| compare_doc_order(dom, a, b));
    }
    connected
        .into_iter()
        .map(|(_, slot_idx)| dom.text_content(slot_idx))
        .collect()
}

fn connected_style_chain(dom: &SlabDom, doc_slot: u32, style_slot: u32) -> Option<Vec<u32>> {
    let mut chain = Vec::new();
    let mut cur = style_slot;
    while chain.len() <= MAX_CASCADE_DEPTH + 1 {
        let slot = dom.get(cur)?;
        if cur != style_slot
            && slot
                .tag()
                .is_some_and(|tag| tag.eq_ignore_ascii_case("style"))
        {
            return None;
        }
        chain.push(cur);
        if cur == doc_slot {
            chain.reverse();
            return Some(chain);
        }
        if slot.parent == NO_NODE {
            return None;
        }
        cur = slot.parent;
    }
    None
}

fn compare_doc_order(dom: &SlabDom, a: &[u32], b: &[u32]) -> Ordering {
    let min_len = a.len().min(b.len());
    for i in 1..min_len {
        if a[i] != b[i] {
            let parent_slot = a[i - 1];
            let Some(parent) = dom.get(parent_slot) else {
                return a[i].cmp(&b[i]);
            };
            let pos_a = parent.children.iter().position(|&c| c == a[i]);
            let pos_b = parent.children.iter().position(|&c| c == b[i]);
            return pos_a.cmp(&pos_b);
        }
    }
    a.len().cmp(&b.len())
}

fn build_ancestor_chain(dom: &SlabDom, target_slot: u32) -> Option<Vec<u32>> {
    let doc_slot = dom.document_slot();
    let mut chain = Vec::new();
    let mut cur = target_slot;
    while chain.len() <= MAX_CASCADE_DEPTH + 1 {
        let slot = dom.get(cur)?;
        chain.push(cur);
        if cur == doc_slot {
            chain.reverse();
            return Some(chain);
        }
        if slot.parent != NO_NODE {
            cur = slot.parent;
        } else {
            let host = slot.shadow_host?;
            if !matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Open)) {
                return None;
            }
            if !dom
                .get(host)
                .is_some_and(|h| matches!(h.kind, NodeKind::Element { .. }))
            {
                return None;
            }
            cur = host;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::css::{ColorScheme, compute_styles_with_media_and_extra};
    use crate::dom::parse_html_chunked;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.slot_capacity() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element with id={id}");
    }

    #[test]
    fn single_element_style_matches_full_cascade_across_features() {
        let html = r#"<!doctype html><html><head><style>
            @layer base, theme;
            @property --accent {
                syntax: "<color>";
                inherits: true;
                initial-value: #224466;
            }
            :root {
                --pad: 14px;
                --fg: #123456;
                font-size: 1.25rem;
            }
            @layer base {
                .card > .title { color: red; font-size: 1.5em; }
            }
            @layer theme {
                .card > .title { color: var(--fg); }
            }
            .list > li:nth-child(2n+1) { padding-left: var(--pad); font-weight: 700; }
            .lead + .sibling { margin-top: 8px; visibility: hidden; }
            .lead ~ .later { opacity: 0.75; }
            #container { container-type: inline-size; container-name: box; width: 480px; }
            @container box (min-width: 400px) {
                #cq-child { display: flex; gap: 10px; }
            }
            @media (max-width: 700px) and (prefers-color-scheme: dark) {
                #responsive { background-color: #102030; color: #ffffff; }
            }
        </style><style>
            #override { color: #00aa00; }
        </style></head><body>
            <div id="root-card" class="card" style="font-family: 'DejaVu Sans', sans-serif; color: #334455;">
                <h2 id="title" class="title" style="padding-top: 2rem;">Heading</h2>
                <ul id="list" class="list">
                    <li id="li1" class="lead">One</li>
                    <li id="li2" class="sibling">Two</li>
                    <li id="li3" class="later" style="color: #990000 !important;">Three</li>
                </ul>
                <div id="container"><div id="cq-child"><span id="cq-leaf">Leaf</span></div></div>
                <div id="responsive">Media</div>
                <div id="override" style="border-width: 2px;">Override</div>
            </div>
        </body></html>"#;

        let dom = parse_html_chunked(html);
        let extra = &[
            "#override { opacity: 0.4; --extra-var: 42px; }",
            "#title { margin-bottom: 1.5em; }",
        ];
        let dark_narrow = MediaEnv {
            viewport_width: 600.0,
            viewport_height: 800.0,
            color_scheme: ColorScheme::Dark,
        };

        for env in [MediaEnv::default(), dark_narrow] {
            let full = compute_styles_with_media_and_extra(&dom, &env, extra);
            let compiled = CompiledStylesheet::compile(&dom, &env, extra);

            for slot in dom.iter_slots() {
                let expected = full.get(&slot.slot_index).cloned();
                let actual_compiled =
                    compiled.resolve_element(&dom, slot.slot_index, &InteractionState::default());
                let actual_single =
                    compute_single_element_style(&dom, slot.slot_index, &env, extra);
                assert_eq!(
                    actual_compiled, expected,
                    "compiled mismatch on slot {} ({:?})",
                    slot.slot_index, slot.kind
                );
                assert_eq!(
                    actual_single, expected,
                    "single mismatch on slot {} ({:?})",
                    slot.slot_index, slot.kind
                );
            }
        }

        let compiled = CompiledStylesheet::compile(&dom, &MediaEnv::default(), extra);
        let (_, props) = compiled
            .resolve_element_with_custom_props(
                &dom,
                find_slot_by_id(&dom, "override"),
                &InteractionState::default(),
            )
            .expect("override slot resolved");
        let props = props.expect("override slot has custom properties");
        assert_eq!(props.get("--fg").map(String::as_str), Some("#123456"));
        assert_eq!(props.get("--accent").map(String::as_str), Some("#224466"));
        assert_eq!(props.get("--extra-var").map(String::as_str), Some("42px"));
    }

    #[test]
    fn single_element_style_handles_shadow_roots_and_detached_nodes() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                #host { color: #112233; --tok: 9px; }
                span { font-weight: 700; }
            </style></head><body><div id="host"></div><div id="closed-host"></div></body></html>"#,
        );
        let host = find_slot_by_id(&dom, "host");
        let open_sr = dom.attach_shadow(host, ShadowMode::Open).expect("open sr");
        let open_span = dom.alloc_slot(
            NodeKind::Element {
                tag: "span".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(open_sr, open_span);

        let closed_host = find_slot_by_id(&dom, "closed-host");
        let closed_sr = dom
            .attach_shadow(closed_host, ShadowMode::Closed)
            .expect("closed sr");
        let closed_span = dom.alloc_slot(
            NodeKind::Element {
                tag: "span".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(closed_sr, closed_span);

        let detached = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );

        let env = MediaEnv::default();
        let full = compute_styles_with_media_and_extra(&dom, &env, &[]);
        for slot_idx in [host, open_sr, open_span, closed_sr, closed_span, detached] {
            assert_eq!(
                compute_single_element_style(&dom, slot_idx, &env, &[]),
                full.get(&slot_idx).cloned(),
                "mismatch for slot {slot_idx}"
            );
        }
    }
}
