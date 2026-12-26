//! Per-font/script OpenType lookup preparation, coverage filters, and bounded width cache.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock, RwLock};

use skrifa::instance::{LocationRef, Size};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::gpos::{
    MarkBasePos, MarkLigPos, MarkMarkPos, PairPos, PositionSubtables, SinglePos,
};
use skrifa::raw::tables::gsub::{
    AlternateSubst, LigatureSubst, MultipleSubst, SingleSubst, SubstitutionChainContext,
    SubstitutionSequenceContext, SubstitutionSubtables,
};
use skrifa::raw::tables::layout::CoverageTable;
use skrifa::{FontRef, MetadataProvider};

use crate::fonts::BUNDLED_ORLO_FONTS;
use crate::opentype_shaper::{FEAT_GLOBAL, GlyphSlot, PositionedGlyph, collect_active_lookups};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{ScriptKind, TextDirection};

/// Maximum glyph-ID span represented as a dense `u64` bitset (`<= 1 KiB` per lookup).
const MAX_BITSET_SPAN: usize = 8_192;
/// Maximum number of cached font metadata records.
const MAX_PREPARED_FONTS: usize = 64;
/// Maximum number of cached `(FontIdentity, ScriptKind)` lookup tables.
const MAX_PREPARED_SCRIPTS: usize = 256;
/// Maximum number of entries in the bounded shaped-width cache.
pub(crate) const MAX_WIDTH_CACHE_ENTRIES: usize = 8_192;
/// Maximum UTF-8 byte length eligible for the bounded width cache.
const MAX_CACHED_TEXT_BYTES: usize = 256;

const HASH_PRIME_A: u64 = 0x9e37_79b9_7f4a_7c15;
const HASH_PRIME_B: u64 = 0xbf58_476d_1ce4_e5b9;

/// Collision-resistant identity for exact font bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FontIdentity {
    pub(crate) len: usize,
    pub(crate) hash_lo: u64,
    pub(crate) hash_hi: u64,
}

impl FontIdentity {
    /// Compute the identity for `font`.
    ///
    /// Bundled static Orlo faces match by static pointer identity in O(1);
    /// all other fonts are fingerprinted with a 128-bit hash over all bytes and length.
    #[must_use]
    pub(crate) fn for_font(font: &FontRef<'_>) -> Self {
        let bytes = font.data().as_bytes();
        if let Some(id) = static_bundled_identity(bytes) {
            return id;
        }
        Self::from_bytes(bytes)
    }

    /// Compute a 128-bit content hash over all bytes plus length.
    #[must_use]
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        let mut h1 = (bytes.len() as u64).wrapping_mul(HASH_PRIME_A) ^ 0x243f_6a88_85a3_08d3;
        let mut h2 = (bytes.len() as u64).wrapping_mul(HASH_PRIME_B) ^ 0x1319_8a2e_0370_7344;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for chunk in chunks {
            let word = u64::from_le_bytes(*chunk);
            h1 = h1.rotate_left(13) ^ word;
            h1 = h1.wrapping_mul(HASH_PRIME_A);
            h2 = h2.rotate_right(17) ^ word.wrapping_add(HASH_PRIME_B);
            h2 = h2.wrapping_mul(HASH_PRIME_B);
        }
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            let word = u64::from_le_bytes(tail);
            h1 = (h1 ^ word).wrapping_mul(HASH_PRIME_A);
            h2 = (h2 ^ word).wrapping_mul(HASH_PRIME_B);
        }
        h1 ^= h1 >> 30;
        h2 ^= h2 >> 29;
        Self {
            len: bytes.len(),
            hash_lo: h1,
            hash_hi: h2,
        }
    }
}

fn static_bundled_identity(bytes: &[u8]) -> Option<FontIdentity> {
    static BUNDLED_IDS: OnceLock<Vec<(&'static [u8], FontIdentity)>> = OnceLock::new();
    let table = BUNDLED_IDS.get_or_init(|| {
        BUNDLED_ORLO_FONTS
            .iter()
            .map(|face| (face.bytes, FontIdentity::from_bytes(face.bytes)))
            .collect()
    });
    let ptr = bytes.as_ptr();
    let len = bytes.len();
    table
        .iter()
        .find(|&&(b, _)| b.len() == len && std::ptr::eq(b.as_ptr(), ptr))
        .map(|&(_, id)| id)
}

/// Fast glyph-ID coverage filter for an OpenType lookup's first/input glyph position.
#[derive(Debug, Clone)]
pub(crate) enum CoverageFilter {
    /// Lookup covers no glyphs and can always be skipped.
    Empty,
    /// Conservative fallback when coverage cannot be enumerated safely.
    All,
    /// Dense bitset covering `min_gid..=max_gid`.
    Bitset {
        min_gid: u16,
        max_gid: u16,
        words: Vec<u64>,
    },
    /// Sorted unique glyph IDs for sparse high-GID coverages.
    SortedSet {
        min_gid: u16,
        max_gid: u16,
        gids: Vec<u16>,
    },
}

impl CoverageFilter {
    /// Return `true` when `gid` may be covered by this lookup.
    #[inline]
    #[must_use]
    pub(crate) fn matches_gid(&self, gid: u16) -> bool {
        match self {
            Self::Empty => false,
            Self::All => true,
            Self::Bitset {
                min_gid,
                max_gid,
                words,
            } => {
                if gid < *min_gid || gid > *max_gid {
                    return false;
                }
                let offset = usize::from(gid - *min_gid);
                let word_idx = offset >> 6;
                let bit = 1u64 << (offset & 63);
                words.get(word_idx).is_some_and(|w| (w & bit) != 0)
            }
            Self::SortedSet {
                min_gid,
                max_gid,
                gids,
            } => gid >= *min_gid && gid <= *max_gid && gids.binary_search(&gid).is_ok(),
        }
    }

    /// Return `true` when any slot matches both `feature_mask` and this coverage filter.
    #[inline]
    #[must_use]
    pub(crate) fn matches_any_slot_with_mask(
        &self,
        slots: &[GlyphSlot],
        feature_mask: u32,
    ) -> bool {
        match self {
            Self::Empty => false,
            Self::All => {
                feature_mask == FEAT_GLOBAL
                    || slots.iter().any(|s| (s.feature_mask & feature_mask) != 0)
            }
            Self::Bitset { .. } | Self::SortedSet { .. } => slots.iter().any(|s| {
                (feature_mask == FEAT_GLOBAL || (s.feature_mask & feature_mask) != 0)
                    && self.matches_gid(s.glyph_id.to_u32() as u16)
            }),
        }
    }

    /// Return `true` when any positioned glyph in `glyphs` matches this coverage filter.
    #[inline]
    #[must_use]
    pub(crate) fn matches_any_glyph(&self, glyphs: &[PositionedGlyph]) -> bool {
        match self {
            Self::Empty => false,
            Self::All => !glyphs.is_empty(),
            Self::Bitset { .. } | Self::SortedSet { .. } => glyphs
                .iter()
                .any(|g| self.matches_gid(g.glyph_id.to_u32() as u16)),
        }
    }
}

struct CoverageBuilder {
    fallback_all: bool,
    gids: Vec<u16>,
    ranges: Vec<(u16, u16)>,
}

impl CoverageBuilder {
    fn new() -> Self {
        Self {
            fallback_all: false,
            gids: Vec::new(),
            ranges: Vec::new(),
        }
    }

    fn add_table(&mut self, cov: Result<CoverageTable<'_>, skrifa::raw::ReadError>) {
        if self.fallback_all {
            return;
        }
        let Ok(cov) = cov else {
            self.fallback_all = true;
            return;
        };
        match cov {
            CoverageTable::Format1(f1) => {
                for g in f1.glyph_array() {
                    self.gids.push(g.get().to_u16());
                }
            }
            CoverageTable::Format2(f2) => {
                for rec in f2.range_records() {
                    let start = rec.start_glyph_id().to_u16();
                    let end = rec.end_glyph_id().to_u16();
                    if start <= end {
                        self.ranges.push((start, end));
                    }
                }
            }
            _ => self.fallback_all = true,
        }
    }

    fn finish(mut self) -> CoverageFilter {
        if self.fallback_all {
            return CoverageFilter::All;
        }
        if self.gids.is_empty() && self.ranges.is_empty() {
            return CoverageFilter::Empty;
        }
        let mut min_gid = u16::MAX;
        let mut max_gid = 0u16;
        for &g in &self.gids {
            min_gid = min_gid.min(g);
            max_gid = max_gid.max(g);
        }
        for &(s, e) in &self.ranges {
            min_gid = min_gid.min(s);
            max_gid = max_gid.max(e);
        }
        let span = usize::from(max_gid.saturating_sub(min_gid)) + 1;
        if span <= MAX_BITSET_SPAN {
            let word_count = span.div_ceil(64);
            let mut words = vec![0u64; word_count];
            for &g in &self.gids {
                let off = usize::from(g - min_gid);
                words[off >> 6] |= 1u64 << (off & 63);
            }
            for &(s, e) in &self.ranges {
                for g in s..=e {
                    let off = usize::from(g - min_gid);
                    words[off >> 6] |= 1u64 << (off & 63);
                }
            }
            return CoverageFilter::Bitset {
                min_gid,
                max_gid,
                words,
            };
        }
        for &(s, e) in &self.ranges {
            let range_len = usize::from(e.saturating_sub(s)) + 1;
            if self.gids.len().saturating_add(range_len) > 65_536 {
                return CoverageFilter::All;
            }
            self.gids.extend(s..=e);
        }
        self.gids.sort_unstable();
        self.gids.dedup();
        CoverageFilter::SortedSet {
            min_gid,
            max_gid,
            gids: self.gids,
        }
    }
}

fn build_gsub_coverage(subtables: &SubstitutionSubtables<'_>) -> CoverageFilter {
    let mut b = CoverageBuilder::new();
    match subtables {
        SubstitutionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SingleSubst::Format1(f1) => b.add_table(f1.coverage()),
                    SingleSubst::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Multiple(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MultipleSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Alternate(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    AlternateSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Ligature(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    LigatureSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Contextual(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SubstitutionSequenceContext::Format1(f1) => b.add_table(f1.coverage()),
                    SubstitutionSequenceContext::Format2(f2) => b.add_table(f2.coverage()),
                    SubstitutionSequenceContext::Format3(f3) => {
                        if !f3.coverages().is_empty() {
                            b.add_table(f3.coverages().get(0));
                        }
                    }
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::ChainContextual(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SubstitutionChainContext::Format1(f1) => b.add_table(f1.coverage()),
                    SubstitutionChainContext::Format2(f2) => b.add_table(f2.coverage()),
                    SubstitutionChainContext::Format3(f3) => {
                        if !f3.input_coverages().is_empty() {
                            b.add_table(f3.input_coverages().get(0));
                        }
                    }
                    _ => b.fallback_all = true,
                }
            }
        }
        _ => return CoverageFilter::Empty,
    }
    b.finish()
}

fn build_gpos_coverage(subtables: &PositionSubtables<'_>) -> (CoverageFilter, bool) {
    let mut b = CoverageBuilder::new();
    let mut is_pair_or_context = false;
    match subtables {
        PositionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SinglePos::Format1(f1) => b.add_table(f1.coverage()),
                    SinglePos::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::Pair(subs) => {
            is_pair_or_context = true;
            for sub in subs.iter().flatten() {
                match sub {
                    PairPos::Format1(f1) => b.add_table(f1.coverage()),
                    PairPos::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToBase(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkBasePos::Format1(f1) => b.add_table(f1.mark_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToLig(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkLigPos::Format1(f1) => b.add_table(f1.mark_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToMark(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkMarkPos::Format1(f1) => b.add_table(f1.mark1_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        _ => return (CoverageFilter::Empty, false),
    }
    (b.finish(), is_pair_or_context)
}

/// Prepared OpenType lookup entry with pre-computed coverage filter.
#[derive(Debug, Clone)]
pub(crate) struct PreparedLookup {
    pub(crate) lookup_index: u16,
    pub(crate) feature_mask: u32,
    pub(crate) coverage: CoverageFilter,
    pub(crate) is_pair_or_context: bool,
}

/// Cached per-font metadata shared across scripts.
#[derive(Debug)]
pub(crate) struct PreparedFontMeta {
    pub(crate) ascii_gids: [u16; 128],
    pub(crate) units_per_em: u16,
}

impl PreparedFontMeta {
    fn from_font(font: &FontRef<'_>) -> Self {
        let charmap = font.charmap();
        let mut ascii_gids = [0u16; 128];
        for (b, slot) in ascii_gids.iter_mut().enumerate() {
            *slot = charmap
                .map(b as u8 as char)
                .map_or(0, |g| g.to_u32() as u16);
        }
        let units_per_em = font
            .metrics(Size::unscaled(), LocationRef::default())
            .units_per_em;
        Self {
            ascii_gids,
            units_per_em,
        }
    }
}

/// Prepared active `GSUB` and `GPOS` lookup lists for one `(FontIdentity, ScriptKind)`.
#[derive(Debug)]
pub(crate) struct PreparedScriptTables {
    pub(crate) meta: Arc<PreparedFontMeta>,
    pub(crate) gsub_lookups: Vec<PreparedLookup>,
    pub(crate) gpos_lookups: Vec<PreparedLookup>,
}

struct BoundedMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + std::hash::Hash + Clone, V> BoundedMap<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    fn insert(&mut self, key: K, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(value);
            return;
        }
        if self.order.len() >= self.cap
            && let Some(evicted) = self.order.pop_front()
        {
            self.map.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }
}

type ScriptTablesMap = BoundedMap<(FontIdentity, ScriptKind), Arc<PreparedScriptTables>>;

fn font_meta_cache() -> &'static RwLock<BoundedMap<FontIdentity, Arc<PreparedFontMeta>>> {
    static CACHE: OnceLock<RwLock<BoundedMap<FontIdentity, Arc<PreparedFontMeta>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_PREPARED_FONTS)))
}

fn script_tables_cache() -> &'static RwLock<ScriptTablesMap> {
    static CACHE: OnceLock<RwLock<ScriptTablesMap>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_PREPARED_SCRIPTS)))
}

/// Fetch or build cached [`PreparedFontMeta`] for `(font, font_id)`.
#[must_use]
pub(crate) fn prepared_font_meta(
    font: &FontRef<'_>,
    font_id: FontIdentity,
) -> Arc<PreparedFontMeta> {
    if let Ok(guard) = font_meta_cache().read()
        && let Some(meta) = guard.get(&font_id)
    {
        return Arc::clone(meta);
    }
    let meta = Arc::new(PreparedFontMeta::from_font(font));
    if let Ok(mut guard) = font_meta_cache().write() {
        guard.insert(font_id, Arc::clone(&meta));
    }
    meta
}

/// Fetch or build cached [`PreparedScriptTables`] for `(font, font_id, script)`.
#[must_use]
pub(crate) fn prepared_script_tables(
    font: &FontRef<'_>,
    font_id: FontIdentity,
    script: ScriptKind,
) -> Arc<PreparedScriptTables> {
    let key = (font_id, script);
    if let Ok(guard) = script_tables_cache().read()
        && let Some(tables) = guard.get(&key)
    {
        return Arc::clone(tables);
    }
    let meta = prepared_font_meta(font, font_id);
    let gsub_lookups = prepare_gsub_lookups(font, script);
    let gpos_lookups = prepare_gpos_lookups(font, script);
    let tables = Arc::new(PreparedScriptTables {
        meta,
        gsub_lookups,
        gpos_lookups,
    });
    if let Ok(mut guard) = script_tables_cache().write() {
        guard.insert(key, Arc::clone(&tables));
    }
    tables
}

fn prepare_gsub_lookups(font: &FontRef<'_>, script: ScriptKind) -> Vec<PreparedLookup> {
    let Ok(gsub) = font.gsub() else {
        return Vec::new();
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gsub.script_list(), gsub.feature_list(), gsub.lookup_list())
    else {
        return Vec::new();
    };
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut out = Vec::with_capacity(active.len());
    for entry in active {
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        let Ok(subtables) = lookup.subtables() else {
            continue;
        };
        let coverage = build_gsub_coverage(&subtables);
        if matches!(coverage, CoverageFilter::Empty) {
            continue;
        }
        out.push(PreparedLookup {
            lookup_index: entry.lookup_index,
            feature_mask: entry.feature_mask,
            coverage,
            is_pair_or_context: false,
        });
    }
    out
}

fn prepare_gpos_lookups(font: &FontRef<'_>, script: ScriptKind) -> Vec<PreparedLookup> {
    let Ok(gpos) = font.gpos() else {
        return Vec::new();
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gpos.script_list(), gpos.feature_list(), gpos.lookup_list())
    else {
        return Vec::new();
    };
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut out = Vec::with_capacity(active.len());
    for entry in active {
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        let Ok(subtables) = lookup.subtables() else {
            continue;
        };
        let (coverage, is_pair_or_context) = build_gpos_coverage(&subtables);
        if matches!(coverage, CoverageFilter::Empty) {
            continue;
        }
        out.push(PreparedLookup {
            lookup_index: entry.lookup_index,
            feature_mask: entry.feature_mask,
            coverage,
            is_pair_or_context,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WidthCacheKey {
    font_id: FontIdentity,
    weight_bits: u32,
    width_bits: u32,
    italic_bits: u32,
    opsz_bits: Option<u32>,
    size_bits: u32,
    script: ScriptKind,
    dir: TextDirection,
    text: Box<str>,
}

#[inline]
fn norm_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

impl WidthCacheKey {
    fn new(
        font_id: FontIdentity,
        axes: VariableAxisConfig,
        font_px: f32,
        script: ScriptKind,
        dir: TextDirection,
        text: &str,
    ) -> Self {
        Self {
            font_id,
            weight_bits: norm_bits(axes.weight),
            width_bits: norm_bits(axes.width),
            italic_bits: norm_bits(axes.italic),
            opsz_bits: axes.optical_size.map(norm_bits),
            size_bits: norm_bits(font_px),
            script,
            dir,
            text: text.into(),
        }
    }
}

fn width_cache() -> &'static RwLock<BoundedMap<WidthCacheKey, f32>> {
    static CACHE: OnceLock<RwLock<BoundedMap<WidthCacheKey, f32>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_WIDTH_CACHE_ENTRIES)))
}

/// Look up a previously shaped run width in the bounded global cache.
#[must_use]
pub(crate) fn get_cached_width(
    font_id: FontIdentity,
    axes: VariableAxisConfig,
    font_px: f32,
    script: ScriptKind,
    dir: TextDirection,
    text: &str,
) -> Option<f32> {
    if text.len() > MAX_CACHED_TEXT_BYTES {
        return None;
    }
    let key = WidthCacheKey::new(font_id, axes, font_px, script, dir, text);
    width_cache().read().ok()?.get(&key).copied()
}

/// Insert a shaped run width into the bounded global cache.
pub(crate) fn insert_cached_width(
    font_id: FontIdentity,
    axes: VariableAxisConfig,
    font_px: f32,
    script: ScriptKind,
    dir: TextDirection,
    text: &str,
    width: f32,
) {
    if text.len() > MAX_CACHED_TEXT_BYTES || !width.is_finite() {
        return;
    }
    let key = WidthCacheKey::new(font_id, axes, font_px, script, dir, text);
    if let Ok(mut guard) = width_cache().write() {
        guard.insert(key, width);
    }
}
