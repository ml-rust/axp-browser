//! Bucketed CSS rule index and bounded thread-local stylesheet parse cache.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;

use super::at_rules::{LayerRegistry, MediaEnv};
use super::at_rules_ext::ImportRule;
use super::intern::{
    CssAtom, CssInterner, InternedSelector, RuleInvalidationFlags, compile_selector,
};
use super::parser::{ParseContext, parse_stylesheet};
use super::property_registry::PropertyRegistry;
use super::style_map::FxHashMap;
use super::types::StyleRule;

const MAX_CACHED_SHEETS: usize = 256;
const MAX_CACHED_SHEET_BYTES: usize = 4 * 1024 * 1024;
const MAX_CACHED_RULESETS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SheetCacheKey {
    content_hash: u64,
    text_len: usize,
    media_env_key: u64,
}

pub(super) struct ParsedSheet {
    pub(super) rules: Vec<StyleRule>,
    pub(super) local_layers: Vec<String>,
    pub(super) properties: PropertyRegistry,
    pub(crate) font_faces: FontFaceRegistry,
}

impl ParsedSheet {
    /// Return parsed `@font-face` rules retained from this stylesheet.
    #[allow(dead_code)]
    pub(crate) fn font_faces(&self) -> &FontFaceRegistry {
        &self.font_faces
    }
}

struct SheetCache {
    entries: FxHashMap<SheetCacheKey, Arc<ParsedSheet>>,
    order: VecDeque<SheetCacheKey>,
    total_bytes: usize,
}

impl SheetCache {
    fn new() -> Self {
        Self {
            entries: FxHashMap::default(),
            order: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn get(&self, key: &SheetCacheKey) -> Option<Arc<ParsedSheet>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: SheetCacheKey, sheet: Arc<ParsedSheet>) {
        if self.entries.contains_key(&key) || key.text_len > MAX_CACHED_SHEET_BYTES {
            return;
        }
        while self.order.len() >= MAX_CACHED_SHEETS
            || self.total_bytes.saturating_add(key.text_len) > MAX_CACHED_SHEET_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if self.entries.remove(&oldest).is_some() {
                self.total_bytes = self.total_bytes.saturating_sub(oldest.text_len);
            }
        }
        self.order.push_back(key);
        self.total_bytes = self.total_bytes.saturating_add(key.text_len);
        self.entries.insert(key, sheet);
    }
}

/// Pre-compiled combined stylesheet rules, interned selector index, and `@property` registry.
pub(super) struct CompiledRuleSet {
    pub(super) rules: Vec<StyleRule>,
    pub(super) rule_set: RuleSet,
    pub(super) properties: PropertyRegistry,
    pub(super) has_custom_props: bool,
    pub(super) has_container_queries: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RuleSetCacheKey {
    media_env_key: u64,
    sheets_hash: u64,
    sheet_count: usize,
    total_bytes: usize,
}

struct RuleSetCache {
    entries: FxHashMap<RuleSetCacheKey, Arc<CompiledRuleSet>>,
    order: VecDeque<RuleSetCacheKey>,
}

impl RuleSetCache {
    fn new() -> Self {
        Self {
            entries: FxHashMap::default(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, key: &RuleSetCacheKey) -> Option<Arc<CompiledRuleSet>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: RuleSetCacheKey, compiled: Arc<CompiledRuleSet>) {
        if self.entries.contains_key(&key) {
            return;
        }
        while self.order.len() >= MAX_CACHED_RULESETS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(key);
        self.entries.insert(key, compiled);
    }
}

thread_local! {
    static SHEET_CACHE: RefCell<SheetCache> = RefCell::new(SheetCache::new());
    static RULESET_CACHE: RefCell<RuleSetCache> = RefCell::new(RuleSetCache::new());
}

/// Return a cached or freshly compiled [`CompiledRuleSet`] for `dom`'s `<style>` sheets
/// plus `extra_css` against `env`. Built once per unique stylesheet set.
pub(super) fn get_or_compile_ruleset(
    dom: &SlabDom,
    env: &MediaEnv,
    extra_css: &[&str],
) -> Arc<CompiledRuleSet> {
    let env_key = media_env_key(env);
    let style_texts = super::single_style::collect_style_texts_fast(dom);

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut sheet_count = 0usize;
    let mut total_bytes = 0usize;
    for css in style_texts
        .iter()
        .map(String::as_str)
        .chain(extra_css.iter().copied())
    {
        let h = fnv1a_hash(css.as_bytes());
        for b in h.to_le_bytes().into_iter().chain(css.len().to_le_bytes()) {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        sheet_count = sheet_count.saturating_add(1);
        total_bytes = total_bytes.saturating_add(css.len());
    }

    let key = RuleSetCacheKey {
        media_env_key: env_key,
        sheets_hash: hash,
        sheet_count,
        total_bytes,
    };
    if let Some(hit) = RULESET_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }

    let mut rules = Vec::new();
    let mut layers = LayerRegistry::default();
    let mut properties = PropertyRegistry::new();
    let mut next_order = 0usize;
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

    let has_custom_props = !properties.is_empty()
        || rules.iter().any(|r| {
            r.declarations
                .iter()
                .any(|d| d.has_var || d.property.starts_with("--"))
        });
    let has_container_queries = rules.iter().any(|r| r.container_query.is_some());
    let rule_set = RuleSet::from_rules(&rules);
    let compiled = Arc::new(CompiledRuleSet {
        rules,
        rule_set,
        properties,
        has_custom_props,
        has_container_queries,
    });
    RULESET_CACHE.with(|cache| cache.borrow_mut().insert(key, Arc::clone(&compiled)));
    compiled
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub(super) fn media_env_key(env: &MediaEnv) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let w = env.viewport_width.to_bits().to_le_bytes();
    let h = env.viewport_height.to_bits().to_le_bytes();
    let scheme = match env.color_scheme {
        super::at_rules::ColorScheme::Light => 0u8,
        super::at_rules::ColorScheme::Dark => 1u8,
    };
    for b in w.into_iter().chain(h).chain(std::iter::once(scheme)) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Return a cached or freshly parsed stylesheet for `(css, env)`.
pub(super) fn parse_stylesheet_cached(css: &str, env: &MediaEnv, env_key: u64) -> Arc<ParsedSheet> {
    let key = SheetCacheKey {
        content_hash: fnv1a_hash(css.as_bytes()),
        text_len: css.len(),
        media_env_key: env_key,
    };
    if let Some(hit) = SHEET_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }

    let mut rules = Vec::new();
    let mut layers = LayerRegistry::default();
    let mut properties = PropertyRegistry::new();
    let mut font_faces = FontFaceRegistry::new();
    let mut imports: Vec<ImportRule> = Vec::new();
    let mut next_order = 0usize;
    let mut pctx = ParseContext {
        env,
        layers: &mut layers,
        properties: &mut properties,
        font_faces: &mut font_faces,
        imports: &mut imports,
        out: &mut rules,
        next_order: &mut next_order,
        string_pool: FxHashMap::default(),
    };
    parse_stylesheet(css, &mut pctx);

    let sheet = Arc::new(ParsedSheet {
        rules,
        local_layers: layers.into_names(),
        properties,
        font_faces,
    });
    SHEET_CACHE.with(|cache| cache.borrow_mut().insert(key, Arc::clone(&sheet)));
    sheet
}

/// Merge a cached [`ParsedSheet`] into the document's combined rule list, layers, properties,
/// and optional `@font-face` registry.
pub(super) fn merge_parsed_sheet(
    sheet: &ParsedSheet,
    layers: &mut LayerRegistry,
    properties: &mut PropertyRegistry,
    out_font_faces: Option<&mut FontFaceRegistry>,
    out_rules: &mut Vec<StyleRule>,
    next_order: &mut usize,
) {
    let mut rank_map = Vec::with_capacity(sheet.local_layers.len());
    for name in &sheet.local_layers {
        let global_rank = if name.starts_with("\0anon-") {
            layers.register_anon()
        } else {
            layers.register_named(name)
        };
        rank_map.push(global_rank);
    }

    properties.merge_from(&sheet.properties);
    if let Some(target) = out_font_faces {
        for face in sheet.font_faces.faces() {
            target.register(face.clone());
        }
    }

    out_rules.reserve(sheet.rules.len());
    for rule in &sheet.rules {
        let mut cloned = rule.clone();
        cloned.layer_rank = rule.layer_rank.and_then(|r| rank_map.get(r).copied());
        cloned.order = *next_order;
        *next_order = next_order.saturating_add(1);
        out_rules.push(cloned);
    }
}

/// Reusable scratch buffers for candidate rule collection and deduplication.
#[derive(Default)]
pub(super) struct RuleScratch {
    seen_stamp: Vec<u32>,
    stamp: u32,
    candidates: Vec<usize>,
}

impl RuleScratch {
    pub(super) fn ensure_len(&mut self, rule_count: usize) {
        if self.seen_stamp.len() < rule_count {
            self.seen_stamp.resize(rule_count, 0);
        }
    }

    fn next_stamp(&mut self) -> u32 {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen_stamp.fill(0);
            self.stamp = 1;
        }
        self.stamp
    }

    fn push_unique(&mut self, idx: usize, stamp: u32) {
        if let Some(slot) = self.seen_stamp.get_mut(idx)
            && *slot != stamp
        {
            *slot = stamp;
            self.candidates.push(idx);
        }
    }
}

/// Rightmost-compound bucket index over a stylesheet rule list using interned `CssAtom` keys.
#[derive(Debug, Default)]
pub(super) struct RuleSet {
    pub(super) interner: CssInterner,
    pub(super) compiled: Vec<InternedSelector>,
    pub(super) invalidation: RuleInvalidationFlags,
    by_id: FxHashMap<CssAtom, Vec<usize>>,
    by_class: FxHashMap<CssAtom, Vec<usize>>,
    by_tag: FxHashMap<CssAtom, Vec<usize>>,
    universal: Vec<usize>,
}

impl RuleSet {
    /// Build an interned, bucketed index over `rules`.
    pub(super) fn from_rules(rules: &[StyleRule]) -> Self {
        let mut set = Self {
            compiled: Vec::with_capacity(rules.len()),
            ..Self::default()
        };
        for (idx, rule) in rules.iter().enumerate() {
            let compiled =
                compile_selector(&rule.selector, &mut set.interner, &mut set.invalidation);
            let subject = &compiled.subject;
            if let Some(id_atom) = subject.id {
                set.by_id.entry(id_atom).or_default().push(idx);
            } else if let Some(&cls_atom) = subject.classes.first() {
                set.by_class.entry(cls_atom).or_default().push(idx);
            } else if let Some(tag_atom) = subject.tag {
                set.by_tag.entry(tag_atom).or_default().push(idx);
            } else {
                set.universal.push(idx);
            }
            set.compiled.push(compiled);
        }
        set
    }

    /// Populate `scratch.candidates` with deduplicated candidate rule indices for an element's
    /// pre-interned `(tag_atom, id_atom, class_atoms)`.
    pub(super) fn collect_candidates_by_atoms<'a>(
        &self,
        tag_atom: Option<CssAtom>,
        id_atom: Option<CssAtom>,
        class_atoms: &[CssAtom],
        scratch: &'a mut RuleScratch,
    ) -> &'a [usize] {
        scratch.candidates.clear();
        let stamp = scratch.next_stamp();

        if let Some(id) = id_atom
            && let Some(bucket) = self.by_id.get(&id)
        {
            for &idx in bucket {
                scratch.push_unique(idx, stamp);
            }
        }

        for cls in class_atoms {
            if let Some(bucket) = self.by_class.get(cls) {
                for &idx in bucket {
                    scratch.push_unique(idx, stamp);
                }
            }
        }

        if let Some(tag) = tag_atom
            && let Some(bucket) = self.by_tag.get(&tag)
        {
            for &idx in bucket {
                scratch.push_unique(idx, stamp);
            }
        }

        for &idx in &self.universal {
            scratch.push_unique(idx, stamp);
        }

        &scratch.candidates
    }

    /// Return the bucket sizes `(by_id, by_class, by_tag, universal)` for testing.
    #[cfg(test)]
    pub(super) fn bucket_counts(&self) -> (usize, usize, usize, usize) {
        (
            self.by_id.values().map(Vec::len).sum(),
            self.by_class.values().map(Vec::len).sum(),
            self.by_tag.values().map(Vec::len).sum(),
            self.universal.len(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::css::types::Color;
    use crate::dom::parse_html_chunked;

    #[test]
    fn rule_set_buckets_by_id_class_tag_and_universal() {
        let css = r#"
            #hero { color: #111111; }
            .card.featured { color: #222222; }
            div { color: #333333; }
            * { color: #444444; }
            [data-x] { color: #555555; }
            .wrap > p { color: #666666; }
        "#;
        let env = MediaEnv::default();
        let sheet = parse_stylesheet_cached(css, &env, media_env_key(&env));
        let set = RuleSet::from_rules(&sheet.rules);
        assert_eq!(set.bucket_counts(), (1, 1, 2, 2));

        let mut scratch = RuleScratch::default();
        scratch.ensure_len(sheet.rules.len());
        let id_atom = set.interner.get("hero");
        let cls_card = set.interner.get("card").expect("card atom");
        let tag_div = set.interner.get("div");

        let candidates =
            set.collect_candidates_by_atoms(tag_div, id_atom, &[cls_card], &mut scratch);
        // Should include #hero, .card.featured, div, *, [data-x] — NOT .wrap > p (tag p).
        assert_eq!(candidates.len(), 5);
        assert!(!candidates.contains(&5));
    }

    #[test]
    fn indexed_cascade_preserves_specificity_and_source_order() {
        let html = r#"<!doctype html><html><head><style>
            * { color: #010101; }
            div { color: #020202; }
            .a { color: #030303; }
            .b { color: #040404; }
            .a.b { color: #050505; }
            .b.a { color: #060606; }
            #target { color: #070707; }
            div#target { color: #080808; }
        </style></head><body>
            <div id="target" class="a b">T</div>
            <div id="cls" class="a b">C</div>
            <div id="tag">G</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let color_of = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            styles.get(&slot).and_then(|s| s.color)
        };
        assert_eq!(
            color_of("target"),
            Some(Color {
                r: 0x08,
                g: 0x08,
                b: 0x08,
                a: 255
            })
        );
        assert_eq!(
            color_of("cls"),
            Some(Color {
                r: 0x06,
                g: 0x06,
                b: 0x06,
                a: 255
            })
        );
        assert_eq!(
            color_of("tag"),
            Some(Color {
                r: 0x02,
                g: 0x02,
                b: 0x02,
                a: 255
            })
        );
    }

    #[test]
    fn rules_share_declarations_and_custom_prop_values_and_bound_ruleset_cache() {
        let css = r#"
            .a, .b, .c {
                --shared: #112233;
                color: #112233;
            }
            .d {
                --other: #112233;
            }
        "#;
        let env = MediaEnv::default();
        let sheet = parse_stylesheet_cached(css, &env, media_env_key(&env));
        assert_eq!(sheet.rules.len(), 4);
        assert!(Arc::ptr_eq(
            &sheet.rules[0].declarations,
            &sheet.rules[1].declarations
        ));
        assert!(Arc::ptr_eq(
            &sheet.rules[1].declarations,
            &sheet.rules[2].declarations
        ));
        assert!(Arc::ptr_eq(
            &sheet.rules[0].declarations[0].value,
            &sheet.rules[3].declarations[0].value
        ));

        RULESET_CACHE.with(|cache| cache.borrow_mut().entries.clear());
        RULESET_CACHE.with(|cache| cache.borrow_mut().order.clear());
        let dom = parse_html_chunked("<!doctype html><html><body><div></div></body></html>");
        let sheets: Vec<String> = (0..12)
            .map(|i| format!(".item-{i} {{ color: #123456; }}"))
            .collect();
        for i in 1..=sheets.len() {
            let refs: Vec<&str> = sheets[..i].iter().map(String::as_str).collect();
            let _ = get_or_compile_ruleset(&dom, &env, &refs);
        }
        let cached_count = RULESET_CACHE.with(|cache| cache.borrow().entries.len());
        assert!(
            cached_count <= MAX_CACHED_RULESETS,
            "expected <= {MAX_CACHED_RULESETS} cached rulesets, got {cached_count}"
        );
    }
}
