//! Interned dense `StyleMap` storing deduplicated `ComputedStyle` records by slot index.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Fast, non-cryptographic hasher for internal lookup tables with numeric keys.
#[derive(Default)]
pub(super) struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add_to_hash(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.add_to_hash(u64::from_ne_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            if let Some(dst) = buf.get_mut(..rem.len()) {
                dst.copy_from_slice(rem);
            }
            self.add_to_hash(u64::from_ne_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_to_hash(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_to_hash(i as u64);
    }
}

pub(super) type FxBuildHasher = BuildHasherDefault<FxHasher>;
pub(super) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

use super::types::{
    BorderRadii, BoxEdges, BoxShadow, ComputedStyle, GradientStop, GridTrack, GridTrackBound,
    GridTracks, Length, LinearGradient, Transform2D,
};

/// Sentinel index in [`StyleMap::slot_to_id`] marking a slot with no style entry.
const ABSENT_STYLE_ID: u32 = u32::MAX;

/// Dense, interned map from `SlabDom` slot index to its resolved [`ComputedStyle`].
///
/// Identical styles share a single entry in the internal pool so large documents
/// store only a 4-byte pool index per DOM slot with zero hash-table overhead.
#[derive(Debug, Clone, Default)]
pub struct StyleMap {
    slot_to_id: Vec<u32>,
    pool: Vec<ComputedStyle>,
    populated: usize,
}

impl StyleMap {
    /// Create an empty `StyleMap`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty `StyleMap` with pre-allocated slot capacity.
    #[must_use]
    pub fn with_capacity(slot_capacity: usize) -> Self {
        Self {
            slot_to_id: Vec::with_capacity(slot_capacity),
            pool: Vec::new(),
            populated: 0,
        }
    }

    /// Return the computed style for `slot`, if present.
    #[must_use]
    pub fn get(&self, slot: &u32) -> Option<&ComputedStyle> {
        let &pool_id = self.slot_to_id.get(*slot as usize)?;
        if pool_id == ABSENT_STYLE_ID {
            return None;
        }
        self.pool.get(pool_id as usize)
    }

    /// Insert `style` for `slot`, reusing the slot's existing entry if unchanged and
    /// deduplicating against small pools.
    pub fn insert(&mut self, slot: u32, style: ComputedStyle) {
        if let Some(&prev_id) = self.slot_to_id.get(slot as usize)
            && prev_id != ABSENT_STYLE_ID
            && self
                .pool
                .get(prev_id as usize)
                .is_some_and(|old| style_eq_bits(old, &style))
        {
            return;
        }
        let existing_id = if self.pool.len() <= 64 {
            self.pool
                .iter()
                .position(|candidate| style_eq_bits(candidate, &style))
                .and_then(|idx| u32::try_from(idx).ok())
                .filter(|&id| id != ABSENT_STYLE_ID)
        } else {
            None
        };
        let pool_id = match existing_id {
            Some(id) => id,
            None => {
                let Some(next_id) = u32::try_from(self.pool.len())
                    .ok()
                    .filter(|&id| id != ABSENT_STYLE_ID)
                else {
                    return;
                };
                self.pool.push(style);
                next_id
            }
        };
        self.set_slot_pool_id(slot, pool_id);
    }

    /// Return `true` when `slot` has a computed style entry.
    #[must_use]
    pub fn contains_key(&self, slot: &u32) -> bool {
        self.get(slot).is_some()
    }

    /// Return the number of DOM slots with a computed style entry.
    #[must_use]
    pub fn len(&self) -> usize {
        self.populated
    }

    /// Return `true` when no DOM slots have a computed style entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.populated == 0
    }

    /// Return the number of unique interned [`ComputedStyle`] records in the pool.
    #[must_use]
    pub fn unique_style_count(&self) -> usize {
        self.pool.len()
    }

    /// Iterate over unique interned [`ComputedStyle`] entries in the pool.
    pub fn values(&self) -> impl Iterator<Item = &ComputedStyle> {
        self.pool.iter()
    }

    /// Iterate over `(slot_index, &ComputedStyle)` pairs in ascending slot order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &ComputedStyle)> {
        self.slot_to_id
            .iter()
            .enumerate()
            .filter_map(|(slot_idx, &pool_id)| {
                if pool_id == ABSENT_STYLE_ID {
                    return None;
                }
                let slot = u32::try_from(slot_idx).ok()?;
                let style = self.pool.get(pool_id as usize)?;
                Some((slot, style))
            })
    }

    fn set_slot_pool_id(&mut self, slot: u32, pool_id: u32) {
        let idx = slot as usize;
        if idx >= self.slot_to_id.len() {
            self.slot_to_id
                .resize(idx.saturating_add(1), ABSENT_STYLE_ID);
        }
        if let Some(entry) = self.slot_to_id.get_mut(idx) {
            if *entry == ABSENT_STYLE_ID {
                self.populated = self.populated.saturating_add(1);
            }
            *entry = pool_id;
        }
    }
}

/// Temporary deduplicating builder for [`StyleMap`] used during CSS cascade.
///
/// Drops its hash index before returning the compact [`StyleMap`].
pub(super) struct StyleInterner {
    map: StyleMap,
    buckets: FxHashMap<u64, Vec<u32>>,
}

impl StyleInterner {
    pub(super) fn with_capacity(slot_capacity: usize) -> Self {
        Self {
            map: StyleMap::with_capacity(slot_capacity),
            buckets: HashMap::with_capacity_and_hasher(64, FxBuildHasher::default()),
        }
    }

    pub(super) fn get(&self, slot: u32) -> Option<&ComputedStyle> {
        self.map.get(&slot)
    }

    pub(super) fn insert(&mut self, slot: u32, style: ComputedStyle) {
        let hash = hash_computed_style(&style);
        if let Some(candidates) = self.buckets.get(&hash) {
            for &pool_id in candidates {
                if let Some(existing) = self.map.pool.get(pool_id as usize)
                    && style_eq_bits(existing, &style)
                {
                    self.map.set_slot_pool_id(slot, pool_id);
                    return;
                }
            }
        }
        let Some(next_id) = u32::try_from(self.map.pool.len())
            .ok()
            .filter(|&id| id != ABSENT_STYLE_ID)
        else {
            return;
        };
        self.map.pool.push(style);
        self.buckets.entry(hash).or_default().push(next_id);
        self.map.set_slot_pool_id(slot, next_id);
    }

    pub(super) fn into_map(self) -> StyleMap {
        self.map
    }
}

fn hash_computed_style(s: &ComputedStyle) -> u64 {
    let mut h = FxHasher::default();
    hash_box_fields(s, &mut h);
    hash_paint_and_text_fields(s, &mut h);
    hash_flex_grid_fields(s, &mut h);
    h.finish()
}

fn hash_box_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.display.hash(h);
    s.visibility.hash(h);
    s.opacity.to_bits().hash(h);
    s.position.hash(h);
    s.z_index.hash(h);
    s.pointer_events_none.hash(h);
    s.overflow_hidden.hash(h);
    s.text_overflow_ellipsis.hash(h);
    hash_length(s.width, h);
    hash_length(s.height, h);
    hash_length(s.min_width, h);
    hash_length(s.max_width, h);
    hash_length(s.min_height, h);
    hash_length(s.max_height, h);
    hash_length(s.top, h);
    hash_length(s.left, h);
    hash_box_edges(s.margin, h);
    hash_box_edges(s.padding, h);
}

fn hash_paint_and_text_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.background.hash(h);
    hash_opt_gradient(s.background_gradient.as_ref(), h);
    s.color.hash(h);
    s.border_color.hash(h);
    s.border_width.to_bits().hash(h);
    s.border_radius.to_bits().hash(h);
    hash_border_radii(s.border_radii, h);
    hash_opt_box_shadow(s.box_shadow, h);
    s.font_size.to_bits().hash(h);
    s.font_family.hash(h);
    s.font_weight.hash(h);
    s.font_italic.hash(h);
    s.font_stretch.to_bits().hash(h);
    s.white_space.hash(h);
    s.direction.hash(h);
    s.float.hash(h);
    s.text_transform.hash(h);
    s.cursor.hash(h);
    s.webkit_text_security.hash(h);
    s.after_ends_with_space.hash(h);
    s.isolation_isolate.hash(h);
    s.has_transform.hash(h);
    hash_transform(s.transform, h);
    s.has_filter.hash(h);
    s.has_clip_path.hash(h);
    s.contain_paint.hash(h);
}

fn hash_flex_grid_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.flex_direction.hash(h);
    s.flex_wrap.hash(h);
    s.justify_content.hash(h);
    s.align_items.hash(h);
    s.flex_grow.to_bits().hash(h);
    s.flex_shrink.to_bits().hash(h);
    s.gap.to_bits().hash(h);
    s.row_gap.to_bits().hash(h);
    s.column_gap.to_bits().hash(h);
    hash_opt_grid_tracks(s.grid_tracks.as_deref(), h);
    s.grid_column.hash(h);
    s.grid_row.hash(h);
    s.container_type.hash(h);
    s.container_name.hash(h);
}

fn hash_length<H: Hasher>(len: Length, h: &mut H) {
    match len {
        Length::Auto => 0u8.hash(h),
        Length::Px(px) => {
            1u8.hash(h);
            px.to_bits().hash(h);
        }
        Length::Percent(pct) => {
            2u8.hash(h);
            pct.to_bits().hash(h);
        }
        Length::Calc { px, pct } => {
            3u8.hash(h);
            px.to_bits().hash(h);
            pct.to_bits().hash(h);
        }
        Length::Vw(v) => {
            4u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vh(v) => {
            5u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vmin(v) => {
            6u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vmax(v) => {
            7u8.hash(h);
            v.to_bits().hash(h);
        }
    }
}

fn hash_box_edges<H: Hasher>(edges: BoxEdges, h: &mut H) {
    edges.top.to_bits().hash(h);
    edges.right.to_bits().hash(h);
    edges.bottom.to_bits().hash(h);
    edges.left.to_bits().hash(h);
}

fn hash_border_radii<H: Hasher>(radii: BorderRadii, h: &mut H) {
    radii.top_left.to_bits().hash(h);
    radii.top_right.to_bits().hash(h);
    radii.bottom_right.to_bits().hash(h);
    radii.bottom_left.to_bits().hash(h);
}

fn hash_opt_box_shadow<H: Hasher>(shadow: Option<BoxShadow>, h: &mut H) {
    match shadow {
        None => 0u8.hash(h),
        Some(s) => {
            1u8.hash(h);
            s.offset_x.to_bits().hash(h);
            s.offset_y.to_bits().hash(h);
            s.blur.to_bits().hash(h);
            s.spread.to_bits().hash(h);
            s.color.hash(h);
        }
    }
}

fn hash_opt_gradient<H: Hasher>(grad: Option<&LinearGradient>, h: &mut H) {
    match grad {
        None => 0u8.hash(h),
        Some(g) => {
            1u8.hash(h);
            g.angle_deg.to_bits().hash(h);
            g.stops.len().hash(h);
            for stop in &g.stops {
                stop.color.hash(h);
                stop.position.to_bits().hash(h);
            }
        }
    }
}

fn hash_transform<H: Hasher>(tf: Transform2D, h: &mut H) {
    tf.translate_x.to_bits().hash(h);
    tf.translate_y.to_bits().hash(h);
    tf.scale_x.to_bits().hash(h);
    tf.scale_y.to_bits().hash(h);
}

fn hash_opt_grid_tracks<H: Hasher>(tracks: Option<&GridTracks>, h: &mut H) {
    match tracks {
        None => 0u8.hash(h),
        Some(gt) => {
            1u8.hash(h);
            hash_grid_track_slice(&gt.columns, h);
            hash_grid_track_slice(&gt.rows, h);
        }
    }
}

fn hash_grid_track_bound<H: Hasher>(bound: GridTrackBound, h: &mut H) {
    match bound {
        GridTrackBound::Px(px) => {
            0u8.hash(h);
            px.to_bits().hash(h);
        }
        GridTrackBound::Percent(pct) => {
            1u8.hash(h);
            pct.to_bits().hash(h);
        }
        GridTrackBound::Fr(fr) => {
            2u8.hash(h);
            fr.to_bits().hash(h);
        }
        GridTrackBound::Auto => 3u8.hash(h),
    }
}

fn hash_grid_track_slice<H: Hasher>(tracks: &[GridTrack], h: &mut H) {
    tracks.len().hash(h);
    for track in tracks {
        match *track {
            GridTrack::Px(px) => {
                0u8.hash(h);
                px.to_bits().hash(h);
            }
            GridTrack::Fr(fr) => {
                1u8.hash(h);
                fr.to_bits().hash(h);
            }
            GridTrack::Auto => 2u8.hash(h),
            GridTrack::MinMax { min, max } => {
                3u8.hash(h);
                hash_grid_track_bound(min, h);
                hash_grid_track_bound(max, h);
            }
        }
    }
}

pub(crate) fn style_eq_bits(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    box_fields_eq(a, b) && paint_and_text_fields_eq(a, b) && flex_grid_fields_eq(a, b)
}

fn box_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.display == b.display
        && a.visibility == b.visibility
        && a.opacity.to_bits() == b.opacity.to_bits()
        && a.position == b.position
        && a.z_index == b.z_index
        && a.pointer_events_none == b.pointer_events_none
        && a.overflow_hidden == b.overflow_hidden
        && a.text_overflow_ellipsis == b.text_overflow_ellipsis
        && length_eq_bits(a.width, b.width)
        && length_eq_bits(a.height, b.height)
        && length_eq_bits(a.min_width, b.min_width)
        && length_eq_bits(a.max_width, b.max_width)
        && length_eq_bits(a.min_height, b.min_height)
        && length_eq_bits(a.max_height, b.max_height)
        && length_eq_bits(a.top, b.top)
        && length_eq_bits(a.left, b.left)
        && box_edges_eq_bits(a.margin, b.margin)
        && box_edges_eq_bits(a.padding, b.padding)
}

fn paint_and_text_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.background == b.background
        && opt_gradient_eq_bits(
            a.background_gradient.as_ref(),
            b.background_gradient.as_ref(),
        )
        && a.color == b.color
        && a.border_color == b.border_color
        && a.border_width.to_bits() == b.border_width.to_bits()
        && a.border_radius.to_bits() == b.border_radius.to_bits()
        && border_radii_eq_bits(a.border_radii, b.border_radii)
        && opt_box_shadow_eq_bits(a.box_shadow, b.box_shadow)
        && a.font_size.to_bits() == b.font_size.to_bits()
        && a.font_family == b.font_family
        && a.font_weight == b.font_weight
        && a.font_italic == b.font_italic
        && a.font_stretch.to_bits() == b.font_stretch.to_bits()
        && a.white_space == b.white_space
        && a.direction == b.direction
        && a.float == b.float
        && a.text_transform == b.text_transform
        && a.cursor == b.cursor
        && a.webkit_text_security == b.webkit_text_security
        && a.after_ends_with_space == b.after_ends_with_space
        && a.isolation_isolate == b.isolation_isolate
        && a.has_transform == b.has_transform
        && transform_eq_bits(a.transform, b.transform)
        && a.has_filter == b.has_filter
        && a.has_clip_path == b.has_clip_path
        && a.contain_paint == b.contain_paint
}

fn flex_grid_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.flex_direction == b.flex_direction
        && a.flex_wrap == b.flex_wrap
        && a.justify_content == b.justify_content
        && a.align_items == b.align_items
        && a.flex_grow.to_bits() == b.flex_grow.to_bits()
        && a.flex_shrink.to_bits() == b.flex_shrink.to_bits()
        && a.gap.to_bits() == b.gap.to_bits()
        && a.row_gap.to_bits() == b.row_gap.to_bits()
        && a.column_gap.to_bits() == b.column_gap.to_bits()
        && opt_grid_tracks_eq_bits(a.grid_tracks.as_deref(), b.grid_tracks.as_deref())
        && a.grid_column == b.grid_column
        && a.grid_row == b.grid_row
        && a.container_type == b.container_type
        && a.container_name == b.container_name
}

fn length_eq_bits(a: Length, b: Length) -> bool {
    match (a, b) {
        (Length::Auto, Length::Auto) => true,
        (Length::Px(x), Length::Px(y))
        | (Length::Percent(x), Length::Percent(y))
        | (Length::Vw(x), Length::Vw(y))
        | (Length::Vh(x), Length::Vh(y))
        | (Length::Vmin(x), Length::Vmin(y))
        | (Length::Vmax(x), Length::Vmax(y)) => x.to_bits() == y.to_bits(),
        (Length::Calc { px: ax, pct: ap }, Length::Calc { px: bx, pct: bp }) => {
            ax.to_bits() == bx.to_bits() && ap.to_bits() == bp.to_bits()
        }
        _ => false,
    }
}

fn box_edges_eq_bits(a: BoxEdges, b: BoxEdges) -> bool {
    a.top.to_bits() == b.top.to_bits()
        && a.right.to_bits() == b.right.to_bits()
        && a.bottom.to_bits() == b.bottom.to_bits()
        && a.left.to_bits() == b.left.to_bits()
}

fn border_radii_eq_bits(a: BorderRadii, b: BorderRadii) -> bool {
    a.top_left.to_bits() == b.top_left.to_bits()
        && a.top_right.to_bits() == b.top_right.to_bits()
        && a.bottom_right.to_bits() == b.bottom_right.to_bits()
        && a.bottom_left.to_bits() == b.bottom_left.to_bits()
}

fn opt_box_shadow_eq_bits(a: Option<BoxShadow>, b: Option<BoxShadow>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.offset_x.to_bits() == y.offset_x.to_bits()
                && x.offset_y.to_bits() == y.offset_y.to_bits()
                && x.blur.to_bits() == y.blur.to_bits()
                && x.spread.to_bits() == y.spread.to_bits()
                && x.color == y.color
        }
        _ => false,
    }
}

fn opt_gradient_eq_bits(a: Option<&LinearGradient>, b: Option<&LinearGradient>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.angle_deg.to_bits() == y.angle_deg.to_bits()
                && x.stops.len() == y.stops.len()
                && x.stops
                    .iter()
                    .zip(&y.stops)
                    .all(|(s1, s2)| gradient_stop_eq_bits(*s1, *s2))
        }
        _ => false,
    }
}

fn gradient_stop_eq_bits(a: GradientStop, b: GradientStop) -> bool {
    a.color == b.color && a.position.to_bits() == b.position.to_bits()
}

fn transform_eq_bits(a: Transform2D, b: Transform2D) -> bool {
    a.translate_x.to_bits() == b.translate_x.to_bits()
        && a.translate_y.to_bits() == b.translate_y.to_bits()
        && a.scale_x.to_bits() == b.scale_x.to_bits()
        && a.scale_y.to_bits() == b.scale_y.to_bits()
}

fn opt_grid_tracks_eq_bits(a: Option<&GridTracks>, b: Option<&GridTracks>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            grid_track_slice_eq_bits(&x.columns, &y.columns)
                && grid_track_slice_eq_bits(&x.rows, &y.rows)
        }
        _ => false,
    }
}

fn grid_track_bound_eq_bits(a: GridTrackBound, b: GridTrackBound) -> bool {
    match (a, b) {
        (GridTrackBound::Auto, GridTrackBound::Auto) => true,
        (GridTrackBound::Px(ax), GridTrackBound::Px(bx))
        | (GridTrackBound::Percent(ax), GridTrackBound::Percent(bx))
        | (GridTrackBound::Fr(ax), GridTrackBound::Fr(bx)) => ax.to_bits() == bx.to_bits(),
        _ => false,
    }
}

fn grid_track_slice_eq_bits(a: &[GridTrack], b: &[GridTrack]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| match (*x, *y) {
            (GridTrack::Auto, GridTrack::Auto) => true,
            (GridTrack::Px(ax), GridTrack::Px(bx)) | (GridTrack::Fr(ax), GridTrack::Fr(bx)) => {
                ax.to_bits() == bx.to_bits()
            }
            (
                GridTrack::MinMax {
                    min: amin,
                    max: amax,
                },
                GridTrack::MinMax {
                    min: bmin,
                    max: bmax,
                },
            ) => grid_track_bound_eq_bits(amin, bmin) && grid_track_bound_eq_bits(amax, bmax),
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::Display;

    #[test]
    fn interner_deduplicates_identical_styles() {
        let mut interner = StyleInterner::with_capacity(128);
        for slot in 0..100u32 {
            interner.insert(slot, ComputedStyle::default());
        }
        let hidden = ComputedStyle {
            display: Display::None,
            ..ComputedStyle::default()
        };
        interner.insert(50, hidden);

        let map = interner.into_map();
        assert_eq!(map.len(), 100);
        assert_eq!(map.unique_style_count(), 2);
        assert!(!map.is_empty());
        assert!(map.contains_key(&0));
        assert!(!map.contains_key(&100));
        assert_eq!(map.get(&50).map(|s| s.display), Some(Display::None));
        assert_eq!(map.get(&49).map(|s| s.display), Some(Display::Block));
        assert_eq!(map.values().count(), 2);
        assert_eq!(map.iter().count(), 100);
    }

    #[test]
    fn direct_insert_and_nan_bit_equality() {
        let mut map = StyleMap::new();
        assert!(map.is_empty());

        let nan_style = ComputedStyle {
            opacity: f32::NAN,
            ..ComputedStyle::default()
        };
        map.insert(3, nan_style.clone());
        map.insert(7, nan_style);
        assert_eq!(map.len(), 2);
        assert_eq!(map.unique_style_count(), 1);
        assert_eq!(map.iter().map(|(s, _)| s).collect::<Vec<_>>(), vec![3, 7]);
    }
}
