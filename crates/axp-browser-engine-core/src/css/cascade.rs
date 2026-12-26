//! UA defaults, selector matching, specificity sorting, and inheritance cascade.

use std::collections::HashMap;
use std::sync::Arc;

use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

use super::at_rules::{LayerRegistry, MediaEnv};
use super::at_rules_ext::{ContainerSize, element_in_scope, eval_container_query};
use super::custom_props::resolve_var_references;
use super::parser::{apply_declaration, apply_declaration_normalized, parse_declaration_list};
use super::property_registry::{PropertyRegistry, validate_syntax_value};
use super::rule_index::{
    RuleScratch, RuleSet, media_env_key, merge_parsed_sheet, parse_stylesheet_cached,
};
use super::selector::selector_matches_slot_with_state;
use super::style_map::{StyleInterner, StyleMap};
use super::types::{
    ComputedStyle, Declaration, Display, InheritedFlags, InteractionState, Length, StyleRule,
};
use super::ua_defaults::{
    parse_font_size, parse_font_stretch, parse_font_style, parse_font_weight, ua_default_style,
};

pub(super) struct CascadeContext<'a> {
    pub(super) rules: &'a [StyleRule],
    pub(super) rule_set: &'a RuleSet,
    pub(super) properties: &'a PropertyRegistry,
    pub(super) state: &'a InteractionState,
    pub(super) env: &'a MediaEnv,
}

#[derive(Default)]
pub(super) struct CascadeScratch {
    pub(super) rule_scratch: RuleScratch,
    matched_rules: Vec<usize>,
    normal_sheet: Vec<(NormalSortKey, usize, usize)>,
    important_sheet: Vec<(ImportantSortKey, usize, usize)>,
}

/// Compute cascaded styles for every live node in `dom` using default media values.
#[must_use]
pub fn compute_styles(dom: &SlabDom) -> StyleMap {
    compute_styles_with_media(dom, &MediaEnv::default())
}

/// Compute cascaded styles for every live node in `dom` against `env`.
#[must_use]
pub fn compute_styles_with_media(dom: &SlabDom, env: &MediaEnv) -> StyleMap {
    compute_styles_with_cosmetic(dom, env, &[])
}

/// Compute cascaded styles for every live node in `dom` against `env`, parsing
/// `extra_css` stylesheets after in-document `<style>` elements without cloning `dom`.
#[must_use]
pub fn compute_styles_with_media_and_extra(
    dom: &SlabDom,
    env: &MediaEnv,
    extra_css: &[&str],
) -> StyleMap {
    compute_styles_with_state_and_extra(dom, env, &[], &InteractionState::default(), extra_css)
}

/// Compute cascaded styles for every live node in `dom` against `env`, applying
/// author-unmodifiable cosmetic hiding selectors (`display: none !important`).
#[must_use]
pub fn compute_styles_with_cosmetic(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
) -> StyleMap {
    compute_styles_with_state(dom, env, cosmetic_selectors, &InteractionState::default())
}

/// Compute cascaded styles for every live node in `dom` against `env`, cosmetic selectors,
/// and live `:hover`/`:focus`/`:active` `state`.
#[must_use]
pub fn compute_styles_with_state(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
) -> StyleMap {
    compute_styles_with_state_and_extra(dom, env, cosmetic_selectors, state, &[])
}

fn compute_styles_with_state_and_extra(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
) -> StyleMap {
    let mut rules = Vec::new();
    let mut layers = LayerRegistry::default();
    let mut properties = PropertyRegistry::new();
    let mut next_order = 0usize;
    let env_key = media_env_key(env);
    let style_texts = super::single_style::collect_style_texts_fast(dom);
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
    let cctx = CascadeContext {
        rules: &rules,
        rule_set: &rule_set,
        properties: &properties,
        state,
        env,
    };
    let mut styles = StyleInterner::with_capacity(dom.len());
    let root_style = ComputedStyle::default();
    let mut containers: Vec<ContainerSize> = Vec::new();
    let mut scratch = CascadeScratch::default();
    scratch.rule_scratch.ensure_len(rules.len());
    walk_cascade(
        dom,
        dom.document_slot(),
        &root_style,
        None,
        &cctx,
        &mut containers,
        &mut scratch,
        &mut styles,
        0,
    );

    if !cosmetic_selectors.is_empty() {
        apply_cosmetic_rules(dom, cosmetic_selectors, &mut styles);
    }
    styles.into_map()
}

fn apply_cosmetic_rules(dom: &SlabDom, cosmetic_selectors: &[String], styles: &mut StyleInterner) {
    let parsed: Vec<_> = cosmetic_selectors
        .iter()
        .filter_map(|raw| super::selector::parse_selector_list_strict(raw).ok())
        .collect();
    if parsed.is_empty() {
        return;
    }
    apply_cosmetic_walk(dom, dom.document_slot(), &parsed, styles, 0);
}

fn apply_cosmetic_walk(
    dom: &SlabDom,
    slot_idx: u32,
    parsed: &[super::selector::SelectorList],
    styles: &mut StyleInterner,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };
    if matches!(slot.kind, NodeKind::Element { .. })
        && parsed
            .iter()
            .any(|list| super::selector::selector_list_matches(dom, slot_idx, list))
        && let Some(existing) = styles.get(slot_idx)
    {
        if existing.display != Display::None {
            let mut hidden = existing.clone();
            hidden.display = Display::None;
            styles.insert(slot_idx, hidden);
        }
        return;
    }
    for &child in &slot.children {
        apply_cosmetic_walk(dom, child, parsed, styles, depth.saturating_add(1));
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_cascade(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<HashMap<String, String>>>,
    cctx: &CascadeContext<'_>,
    containers: &mut Vec<ContainerSize>,
    scratch: &mut CascadeScratch,
    out: &mut StyleInterner,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };

    let (style, own_props) = match &slot.kind {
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
        walk_cascade(
            dom,
            child,
            &child_parent,
            child_props,
            cctx,
            containers,
            scratch,
            out,
            next_depth,
        );
    }
    if matches!(slot.kind, NodeKind::Element { .. })
        && let Some(sr_slot) = open_shadow
    {
        walk_cascade(
            dom,
            sr_slot,
            &child_parent,
            child_props,
            cctx,
            containers,
            scratch,
            out,
            next_depth,
        );
    }

    if pushed_container {
        let _ = containers.remove(0);
    }
}

pub(super) fn text_child_style(parent_style: &ComputedStyle) -> ComputedStyle {
    ComputedStyle {
        display: Display::Inline,
        visibility: parent_style.visibility,
        pointer_events_none: parent_style.pointer_events_none,
        text_overflow_ellipsis: parent_style.text_overflow_ellipsis,
        webkit_text_security: parent_style.webkit_text_security,
        color: parent_style.color,
        font_size: parent_style.font_size,
        font_family: parent_style.font_family.clone(),
        font_weight: parent_style.font_weight,
        font_italic: parent_style.font_italic,
        font_stretch: parent_style.font_stretch,
        white_space: parent_style.white_space,
        direction: parent_style.direction,
        text_transform: parent_style.text_transform,
        cursor: parent_style.cursor,
        ..ComputedStyle::default()
    }
}

pub(super) fn compute_container_size(
    style: &ComputedStyle,
    env: &MediaEnv,
    containers: &[ContainerSize],
) -> ContainerSize {
    let width = match style.width {
        Length::Px(px) => px,
        Length::Percent(pct) => env.viewport_width * pct / 100.0,
        Length::Calc { px, pct } => env.viewport_width * pct / 100.0 + px,
        Length::Auto => containers.first().map_or(env.viewport_width, |c| c.width),
    };
    let height = match style.height {
        Length::Px(px) => px,
        Length::Percent(pct) => env.viewport_height * pct / 100.0,
        Length::Calc { px, pct } => env.viewport_height * pct / 100.0 + px,
        Length::Auto => env.viewport_height,
    };
    ContainerSize {
        name: style.container_name.clone(),
        width,
        height,
    }
}

type NormalSortKey = (u8, usize, (u32, u32, u32), usize);
type ImportantSortKey = (u8, usize, (u32, u32, u32), usize);

fn normal_sort_key(rule: &StyleRule) -> NormalSortKey {
    match rule.layer_rank {
        Some(rank) => (0, rank, rule.selector.specificity, rule.order),
        None => (1, 0, rule.selector.specificity, rule.order),
    }
}

fn important_sort_key(rule: &StyleRule) -> ImportantSortKey {
    match rule.layer_rank {
        None => (0, 0, rule.selector.specificity, rule.order),
        Some(rank) => (
            1,
            usize::MAX.saturating_sub(rank),
            rule.selector.specificity,
            rule.order,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_element_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<HashMap<String, String>>>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
) -> (ComputedStyle, Option<Arc<HashMap<String, String>>>) {
    let (mut style, direction_set) = ua_default_style(tag, slot, parent_style);
    let mut flags = InheritedFlags {
        direction_set,
        ..InheritedFlags::default()
    };

    collect_matching_rules(dom, slot, tag, cctx, containers, scratch);
    partition_rule_decls(cctx.rules, scratch);

    let inline_decls = slot
        .attr("style")
        .map(parse_declaration_list)
        .unwrap_or_default();
    let (normal_inline, important_inline) = partition_inline_decls(&inline_decls);

    let parent_map = parent_props.map(Arc::as_ref);
    let own_props = collect_custom_props(
        parent_map,
        cctx.properties,
        scratch.normal_sheet.iter().filter_map(|(_, r, d)| {
            cctx.rules
                .get(*r)
                .and_then(|rule| rule.declarations.get(*d))
        }),
        normal_inline.iter().copied(),
        scratch.important_sheet.iter().filter_map(|(_, r, d)| {
            cctx.rules
                .get(*r)
                .and_then(|rule| rule.declarations.get(*d))
        }),
        important_inline.iter().copied(),
    );
    let effective_props = own_props.as_deref().or(parent_map);

    let parent_font_size = parent_style.font_size;
    apply_non_custom_decls(
        &mut style,
        &mut flags,
        scratch.normal_sheet.iter().filter_map(|(_, r, d)| {
            cctx.rules
                .get(*r)
                .and_then(|rule| rule.declarations.get(*d))
        }),
        effective_props,
        parent_font_size,
    );
    apply_non_custom_decls(
        &mut style,
        &mut flags,
        normal_inline,
        effective_props,
        parent_font_size,
    );
    apply_non_custom_decls(
        &mut style,
        &mut flags,
        scratch.important_sheet.iter().filter_map(|(_, r, d)| {
            cctx.rules
                .get(*r)
                .and_then(|rule| rule.declarations.get(*d))
        }),
        effective_props,
        parent_font_size,
    );
    apply_non_custom_decls(
        &mut style,
        &mut flags,
        important_inline,
        effective_props,
        parent_font_size,
    );

    apply_inherited_fallbacks(&mut style, flags, parent_style);
    if style.display == Display::Inline && parent_style.text_overflow_ellipsis {
        style.text_overflow_ellipsis = true;
    }
    (style, own_props)
}

fn collect_matching_rules(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
) {
    scratch.matched_rules.clear();
    if cctx.rules.is_empty() {
        return;
    }
    let candidates = cctx.rule_set.collect_candidates(
        tag,
        slot.attr("id"),
        slot.attr("class"),
        &mut scratch.rule_scratch,
    );
    let slot_idx = slot.slot_index;
    for &rule_idx in candidates {
        let Some(rule) = cctx.rules.get(rule_idx) else {
            continue;
        };
        if let Some(ref cq) = rule.container_query
            && !eval_container_query(cq, containers)
        {
            continue;
        }
        if let Some(ref scope) = rule.scope
            && !element_in_scope(dom, slot_idx, scope)
        {
            continue;
        }
        if selector_matches_slot_with_state(dom, slot_idx, &rule.selector, cctx.state) {
            scratch.matched_rules.push(rule_idx);
        }
    }
}

fn partition_rule_decls(rules: &[StyleRule], scratch: &mut CascadeScratch) {
    scratch.normal_sheet.clear();
    scratch.important_sheet.clear();
    for &rule_idx in &scratch.matched_rules {
        let Some(rule) = rules.get(rule_idx) else {
            continue;
        };
        let n_key = normal_sort_key(rule);
        let i_key = important_sort_key(rule);
        for (decl_idx, decl) in rule.declarations.iter().enumerate() {
            if decl.important {
                scratch.important_sheet.push((i_key, rule_idx, decl_idx));
            } else {
                scratch.normal_sheet.push((n_key, rule_idx, decl_idx));
            }
        }
    }
    scratch.normal_sheet.sort_by_key(|(key, _, _)| *key);
    scratch.important_sheet.sort_by_key(|(key, _, _)| *key);
}

fn partition_inline_decls(inline_decls: &[Declaration]) -> (Vec<&Declaration>, Vec<&Declaration>) {
    let mut normal = Vec::new();
    let mut important = Vec::new();
    for decl in inline_decls {
        if decl.important {
            important.push(decl);
        } else {
            normal.push(decl);
        }
    }
    (normal, important)
}

fn apply_non_custom_decls<'a>(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    decls: impl IntoIterator<Item = &'a Declaration>,
    props: Option<&HashMap<String, String>>,
    parent_font_size: f32,
) {
    for decl in decls {
        if !decl.property.starts_with("--") {
            apply_with_vars(style, flags, decl, props, parent_font_size);
        }
    }
}

fn apply_inherited_fallbacks(
    style: &mut ComputedStyle,
    flags: InheritedFlags,
    parent_style: &ComputedStyle,
) {
    if !flags.visibility_set {
        style.visibility = parent_style.visibility;
    }
    if !flags.pointer_events_set {
        style.pointer_events_none = parent_style.pointer_events_none;
    }
    if !flags.text_security_set {
        style.webkit_text_security = parent_style.webkit_text_security;
    }
    if !flags.color_set {
        style.color = parent_style.color;
    }
    if !flags.font_size_set {
        style.font_size = parent_style.font_size;
    }
    if !flags.white_space_set {
        style.white_space = parent_style.white_space;
    }
    if !flags.direction_set {
        style.direction = parent_style.direction;
    }
    if !flags.text_transform_set {
        style.text_transform = parent_style.text_transform;
    }
    if !flags.cursor_set {
        style.cursor = parent_style.cursor;
    }
}

fn collect_custom_props<'a>(
    parent_props: Option<&HashMap<String, String>>,
    registry: &PropertyRegistry,
    normal_sheet: impl Iterator<Item = &'a Declaration>,
    normal_inline: impl Iterator<Item = &'a Declaration>,
    important_sheet: impl Iterator<Item = &'a Declaration>,
    important_inline: impl Iterator<Item = &'a Declaration>,
) -> Option<Arc<HashMap<String, String>>> {
    let mut own: Option<HashMap<String, String>> = None;
    let init_map = |parent: Option<&HashMap<String, String>>, reg: &PropertyRegistry| {
        let mut map = HashMap::new();
        if let Some(p) = parent {
            for (k, v) in p {
                let inherits = reg.get(k).is_none_or(|def| def.inherits);
                if inherits {
                    map.insert(k.clone(), v.clone());
                }
            }
        }
        for (name, def) in reg.iter() {
            if !map.contains_key(name)
                && let Some(ref init) = def.initial_value
            {
                map.insert(name.clone(), init.clone());
            }
        }
        map
    };

    let mut record = |decl: &'a Declaration| {
        if decl.property.starts_with("--") {
            if let Some(def) = registry.get(&decl.property)
                && !validate_syntax_value(def.syntax, &decl.value)
            {
                return;
            }
            let map = own.get_or_insert_with(|| init_map(parent_props, registry));
            map.insert(decl.property.clone(), decl.value.clone());
        }
    };
    for decl in normal_sheet {
        record(decl);
    }
    for decl in normal_inline {
        record(decl);
    }
    for decl in important_sheet {
        record(decl);
    }
    for decl in important_inline {
        record(decl);
    }
    if own.is_none() && !registry.is_empty() && needs_registry_prop_map(parent_props, registry) {
        own = Some(init_map(parent_props, registry));
    }
    own.map(Arc::new)
}

fn needs_registry_prop_map(
    parent_props: Option<&HashMap<String, String>>,
    registry: &PropertyRegistry,
) -> bool {
    if let Some(p) = parent_props
        && p.keys()
            .any(|k| registry.get(k).is_some_and(|def| !def.inherits))
    {
        return true;
    }
    registry.iter().any(|(name, def)| {
        def.initial_value.is_some() && parent_props.is_none_or(|p| !p.contains_key(name))
    })
}

fn apply_with_vars(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    decl: &Declaration,
    props: Option<&HashMap<String, String>>,
    parent_font_size: f32,
) {
    if decl.has_var {
        let Some(val) = resolve_var_references(&decl.value, props) else {
            return;
        };
        apply_cascaded_declaration(style, flags, &decl.property, &val, parent_font_size);
    } else {
        apply_cascaded_declaration_normalized(
            style,
            flags,
            &decl.property,
            &decl.value,
            &decl.normalized_value,
            parent_font_size,
        );
    }
}

fn apply_cascaded_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
    parent_font_size: f32,
) {
    match property {
        "font-size" => {
            if let Some(px) = parse_font_size(normalized_value, parent_font_size) {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "font-family" => {
            if let Some(family) = parse_font_family_list(raw_value) {
                style.font_family = Some(family);
            }
        }
        "font-weight" => {
            if let Some(weight) = parse_font_weight(normalized_value) {
                style.font_weight = weight;
            }
        }
        "font-style" => {
            if let Some(italic) = parse_font_style(normalized_value) {
                style.font_italic = italic;
            }
        }
        "font-stretch" => {
            if let Some(stretch) = parse_font_stretch(normalized_value) {
                style.font_stretch = stretch;
            }
        }
        "direction" => {
            if let Some(dir) = parse_css_direction(normalized_value) {
                style.direction = Some(dir);
                flags.direction_set = true;
            }
        }
        _ => apply_declaration_normalized(style, flags, property, normalized_value),
    }
}

fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
    parent_font_size: f32,
) {
    match property {
        "font-size" => {
            if let Some(px) = parse_font_size(value, parent_font_size) {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "font-family" => {
            if let Some(family) = parse_font_family_list(value) {
                style.font_family = Some(family);
            }
        }
        "font-weight" => {
            if let Some(weight) = parse_font_weight(value) {
                style.font_weight = weight;
            }
        }
        "font-style" => {
            if let Some(italic) = parse_font_style(value) {
                style.font_italic = italic;
            }
        }
        "font-stretch" => {
            if let Some(stretch) = parse_font_stretch(value) {
                style.font_stretch = stretch;
            }
        }
        "direction" => {
            if let Some(dir) = parse_css_direction(value) {
                style.direction = Some(dir);
                flags.direction_set = true;
            }
        }
        _ => apply_declaration(style, flags, property, value),
    }
}

fn parse_css_direction(raw_val: &str) -> Option<crate::text_shaping::TextDirection> {
    let value = raw_val.trim();
    if value.eq_ignore_ascii_case("rtl") {
        Some(crate::text_shaping::TextDirection::Rtl)
    } else if value.eq_ignore_ascii_case("ltr") {
        Some(crate::text_shaping::TextDirection::Ltr)
    } else {
        None
    }
}

fn parse_font_family_list(raw_val: &str) -> Option<String> {
    let mut families = Vec::new();
    for raw_part in raw_val.split(',') {
        let trimmed = raw_part.trim();
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if !unquoted.is_empty() {
            families.push(unquoted);
        }
    }
    (!families.is_empty()).then(|| families.join(", "))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element with id={id}");
    }

    fn first_text_child(dom: &SlabDom, parent_slot: u32) -> u32 {
        let slot = dom.get(parent_slot).expect("parent slot");
        for &child in &slot.children {
            if let Some(child_slot) = dom.get(child)
                && matches!(child_slot.kind, NodeKind::Text(_))
            {
                return child;
            }
        }
        panic!("missing text child under slot {parent_slot}");
    }

    fn style_at(styles: &StyleMap, slot: u32) -> &ComputedStyle {
        styles.get(&slot).expect("style for slot")
    }

    #[test]
    fn stylesheet_and_inline_font_styles_cascade_and_inherit() {
        let html = r#"<!doctype html><html><head><style>
            .promo { font-family: 'Liberation Sans', sans-serif; font-weight: 700; font-style: italic; }
            .plain { font-weight: normal; font-style: normal; }
        </style></head><body>
            <div id="default">Plain</div>
            <div id="promo" class="promo"><span id="promo-child">Inherited</span></div>
            <div id="parent-inline" style="font-family: DejaVu Sans, serif; font-weight: bolder;">
                <span id="child-inline">From parent</span>
            </div>
            <strong id="ua-strong">Bold</strong>
            <em id="ua-em">Italic</em>
            <h2 id="ua-h2">Heading</h2>
            <cite id="ua-cite">Citation</cite>
            <strong id="override-strong" class="plain">Normal strong</strong>
            <em id="override-em" style="font-style: normal; font-weight: 600;">Normal em</em>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        let default_style = style_at(&styles, find_slot_by_id(&dom, "default"));
        assert_eq!(default_style.font_family, None);
        assert_eq!(default_style.font_weight, 400);
        assert!(!default_style.font_italic);

        let promo_child = find_slot_by_id(&dom, "promo-child");
        let promo_text = first_text_child(&dom, promo_child);
        for slot in [find_slot_by_id(&dom, "promo"), promo_child, promo_text] {
            let st = style_at(&styles, slot);
            assert_eq!(
                st.font_family.as_deref(),
                Some("Liberation Sans, sans-serif")
            );
            assert_eq!(st.font_weight, 700);
            assert!(st.font_italic);
        }

        let child_inline = style_at(&styles, find_slot_by_id(&dom, "child-inline"));
        assert_eq!(
            child_inline.font_family.as_deref(),
            Some("DejaVu Sans, serif")
        );
        assert_eq!(child_inline.font_weight, 700);
        assert!(!child_inline.font_italic);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-strong")).font_weight,
            700
        );
        assert!(!style_at(&styles, find_slot_by_id(&dom, "ua-strong")).font_italic);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-h2")).font_weight,
            700
        );
        assert!(style_at(&styles, find_slot_by_id(&dom, "ua-em")).font_italic);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-em")).font_weight,
            400
        );
        assert!(style_at(&styles, find_slot_by_id(&dom, "ua-cite")).font_italic);

        let override_strong = style_at(&styles, find_slot_by_id(&dom, "override-strong"));
        assert_eq!(override_strong.font_weight, 400);

        let override_em = style_at(&styles, find_slot_by_id(&dom, "override-em"));
        assert!(!override_em.font_italic);
        assert_eq!(override_em.font_weight, 600);
    }

    #[test]
    fn font_family_fallback_list_preserves_and_normalizes_candidates() {
        let html = r#"<!doctype html><html><head><style>
            #multi { font-family: "Missing Font", 'Liberation Sans', DejaVu Sans , sans-serif; }
            #single { font-family: 'Noto Sans'; }
        </style></head><body>
            <div id="multi">Multi</div>
            <div id="single">Single</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "multi"))
                .font_family
                .as_deref(),
            Some("Missing Font, Liberation Sans, DejaVu Sans, sans-serif")
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "single"))
                .font_family
                .as_deref(),
            Some("Noto Sans")
        );
    }

    #[test]
    fn custom_properties_inherit_and_resolve_var_in_cascade() {
        let html = r#"<!doctype html><html><head><style>
            #parent { --fg: #112233; --pad: 12px; }
            #child { color: var(--fg); padding-left: var(--pad); padding-right: var(--missing, 8px); }
            #bad { color: red; color: var(--missing); }
        </style></head><body>
            <div id="parent"><span id="child">ok</span></div>
            <div id="bad">keep</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        let child = style_at(&styles, find_slot_by_id(&dom, "child"));
        assert_eq!(
            child.color,
            Some(super::super::types::Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 255
            })
        );
        assert_eq!(child.padding.left, 12.0);
        assert_eq!(child.padding.right, 8.0);

        let bad = style_at(&styles, find_slot_by_id(&dom, "bad"));
        assert_eq!(
            bad.color,
            Some(super::super::types::Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn media_queries_and_layer_precedence() {
        let html = r#"<!doctype html><html><head><style>
            @layer base, theme;
            @layer theme { #a { color: green; } #b { color: blue !important; } }
            @layer base { #a { color: red; } #b { color: orange !important; } #c { color: navy; } }
            #c { color: teal; }
            #d { color: black; }
            @media (max-width: 600px) and (prefers-color-scheme: dark) {
                #d { color: white; }
            }
            @media print, (min-width: 900px) {
                #e { display: none; }
            }
        </style></head><body>
            <div id="a"></div>
            <div id="b"></div>
            <div id="c"></div>
            <div id="d"></div>
            <div id="e"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);

        let dark_env = MediaEnv {
            viewport_width: 500.0,
            viewport_height: 800.0,
            color_scheme: super::super::at_rules::ColorScheme::Dark,
        };
        let dark_styles = compute_styles_with_media(&dom, &dark_env);
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "a")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            })
        );
        // Earlier layer !important beats later layer !important.
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "b")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 165,
                b: 0,
                a: 255
            })
        );
        // Unlayered normal beats layered normal.
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "c")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 128,
                b: 128,
                a: 255
            })
        );
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "d")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            })
        );
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "e")).display,
            Display::Block
        );

        let wide_styles = compute_styles(&dom);
        assert_eq!(
            style_at(&wide_styles, find_slot_by_id(&dom, "d")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            })
        );
        assert_eq!(
            style_at(&wide_styles, find_slot_by_id(&dom, "e")).display,
            Display::None
        );
    }

    #[test]
    fn nesting_supports_container_scope_and_property_work_end_to_end() {
        let html = r#"<!doctype html><html><head><style>
            @property --brand {
                syntax: "<color>";
                inherits: false;
                initial-value: #00aa00;
            }
            @supports (display: grid) {
                .card {
                    color: var(--brand);
                    & .title { font-weight: 700; }
                }
            }
            @supports (display: masonry) {
                .card { color: red; }
            }
            @scope (.scoped) to (.hole) {
                p { color: blue; }
            }
            #box { container-type: inline-size; container-name: panel; width: 500px; }
            @container panel (min-width: 400px) {
                #box-child { color: orange; }
            }
            @container panel (max-width: 300px) {
                #box-child { color: red; }
            }
        </style></head><body>
            <div id="card" class="card"><span id="title" class="title">T</span></div>
            <div class="scoped">
                <p id="in-scope">in</p>
                <div class="hole"><p id="in-hole">out</p></div>
            </div>
            <div id="box"><div id="box-child">c</div></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "card")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0xaa,
                b: 0,
                a: 255
            })
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "title")).font_weight,
            700
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "in-scope")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "in-hole")).color,
            None
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "box-child")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 165,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn prenormalized_declaration_handles_var_references() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>
                :root { --accent: #112233; --pad: ENV(unknown-inset, 12px); }
                #t { color: var(--accent); padding-top: var(--pad); display: FLEX; }
            </style></head><body><div id="t"></div></body></html>"#,
        );
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(
            s.color,
            Some(super::super::types::Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 255
            })
        );
        assert_eq!(s.padding.top, 12.0);
        assert_eq!(s.display, Display::Flex);
    }

    #[test]
    fn prenormalized_declaration_handles_inline_styles() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><body><div id="t" style="DISPLAY: GRID; OVERFLOW: HIDDEN; padding-left: env(unknown-inset, 8px);"></div></body></html>"#,
        );
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(s.display, Display::Grid);
        assert!(s.overflow_hidden);
        assert_eq!(s.padding.left, 8.0);
    }

    #[test]
    fn prenormalized_declaration_handles_js_style_mutations() {
        let mut dom =
            crate::dom::parse_html_chunked(r#"<html><body><div id="t"></div></body></html>"#);
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                "var el = document.getElementById('t'); el.style.display = 'flex'; el.style.color = '#00ff00';",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("eval js style mutation");
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(s.display, Display::Flex);
        assert_eq!(
            s.color,
            Some(super::super::types::Color {
                r: 0,
                g: 255,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn prenormalized_declaration_handles_stylesheet_add_edit_remove() {
        let mut dom = crate::dom::parse_html_chunked(
            r#"<html><head></head><body><div id="t"></div></body></html>"#,
        );
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                "var s = document.createElement('style'); s.id = 'dyn'; s.textContent = '#t { display: flex; }'; document.head.appendChild(s);",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("add stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Flex
        );

        realm
            .eval_script(
                &mut dom,
                "document.getElementById('dyn').textContent = '#t { display: grid; }';",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("edit stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Grid
        );

        realm
            .eval_script(
                &mut dom,
                "document.getElementById('dyn').remove();",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("remove stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Block
        );
    }

    #[test]
    fn direction_css_and_html_dir_attribute_inherit_and_override() {
        use crate::text_shaping::TextDirection;

        let dom = parse_html_chunked(
            "<div id='outer' dir='rtl'>\
                <span id='inh'>hello</span>\
                <span id='ltr' dir='ltr'>world</span>\
                <span id='auto' dir='auto'>auto</span>\
                <span id='css' style='direction: ltr'>css</span>\
             </div>\
             <div id='css_rtl' style='direction: rtl'><span id='css_child'>مرحبا</span></div>",
        );
        let styles = compute_styles(&dom);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "outer")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "inh")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(
                &styles,
                first_text_child(&dom, find_slot_by_id(&dom, "inh"))
            )
            .direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ltr")).direction,
            Some(TextDirection::Ltr)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "auto")).direction,
            None
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css")).direction,
            Some(TextDirection::Ltr)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css_rtl")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css_child")).direction,
            Some(TextDirection::Rtl)
        );
    }
}
