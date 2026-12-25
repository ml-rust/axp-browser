//! Bucketed CSS rule index and bounded thread-local stylesheet parse cache.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::font_face::FontFaceRegistry;

use super::at_rules::{LayerRegistry, MediaEnv};
use super::at_rules_ext::ImportRule;
use super::parser::{ParseContext, parse_stylesheet};
use super::property_registry::PropertyRegistry;
use super::style_map::FxHashMap;
use super::types::StyleRule;

const MAX_CACHED_SHEETS: usize = 256;
const MAX_CACHED_SHEET_BYTES: usize = 4 * 1024 * 1024;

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

thread_local! {
    static SHEET_CACHE: RefCell<SheetCache> = RefCell::new(SheetCache::new());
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

/// Rightmost-simple-selector bucket index over a stylesheet rule list.
#[derive(Debug, Default)]
pub(super) struct RuleSet {
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

impl RuleSet {
    /// Build a bucketed index over `rules`.
    pub(super) fn from_rules(rules: &[StyleRule]) -> Self {
        let mut set = Self::default();
        for (idx, rule) in rules.iter().enumerate() {
            let subject = &rule.selector.subject;
            if let Some(ref id) = subject.id {
                set.by_id.entry(id.clone()).or_default().push(idx);
            } else if let Some(cls) = subject.classes.last() {
                set.by_class.entry(cls.clone()).or_default().push(idx);
            } else if let Some(ref tag) = subject.tag {
                let key = tag.to_ascii_lowercase();
                set.by_tag.entry(key).or_default().push(idx);
            } else {
                set.universal.push(idx);
            }
        }
        set
    }

    /// Populate `scratch.candidates` with deduplicated candidate rule indices for an element.
    pub(super) fn collect_candidates<'a>(
        &self,
        tag: &str,
        id: Option<&str>,
        classes: Option<&str>,
        scratch: &'a mut RuleScratch,
    ) -> &'a [usize] {
        scratch.candidates.clear();
        let stamp = scratch.next_stamp();

        if let Some(id_val) = id
            && let Some(bucket) = self.by_id.get(id_val)
        {
            for &idx in bucket {
                scratch.push_unique(idx, stamp);
            }
        }

        if let Some(class_attr) = classes {
            for cls in class_attr.split_ascii_whitespace() {
                if let Some(bucket) = self.by_class.get(cls) {
                    for &idx in bucket {
                        scratch.push_unique(idx, stamp);
                    }
                }
            }
        }

        if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            let lower = tag.to_ascii_lowercase();
            if let Some(bucket) = self.by_tag.get(lower.as_str()) {
                for &idx in bucket {
                    scratch.push_unique(idx, stamp);
                }
            }
        } else if let Some(bucket) = self.by_tag.get(tag) {
            for &idx in bucket {
                scratch.push_unique(idx, stamp);
            }
        }

        for &idx in &self.universal {
            scratch.push_unique(idx, stamp);
        }

        &scratch.candidates
    }
}
