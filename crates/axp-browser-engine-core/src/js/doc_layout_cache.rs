//! Per-document layout and incremental style cache for CSSOM geometry queries.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::{EcmaResult, Vm};

use crate::css::{
    ColorScheme, InteractionState, MediaEnv, StyleMap, recompute_styles_incremental_with_extra,
};
use crate::dom::SlabDom;
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{get_vm_data_mut, set_vm_data, type_error};
use crate::js::iframe::with_doc_dom;
use crate::layout::{LayoutTree, Viewport, compute_layout};

const MAX_LAYOUT_CACHE_DOCS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutCacheKey {
    epoch: u64,
    style_epoch: u64,
    vw: u32,
    vh: u32,
    media: u64,
    adopted: u64,
}

impl LayoutCacheKey {
    fn same_style_inputs(self, other: Self) -> bool {
        self.style_epoch == other.style_epoch
            && self.vw == other.vw
            && self.vh == other.vh
            && self.media == other.media
            && self.adopted == other.adopted
    }
}

struct DocLayoutEntry {
    key: LayoutCacheKey,
    styles: StyleMap,
    layout: Arc<LayoutTree>,
}

#[derive(Default)]
struct DocLayoutCache {
    entries: HashMap<Option<u32>, DocLayoutEntry>,
}

fn layout_cache_key(
    env: &MediaEnv,
    adopted: &[String],
    epoch: u64,
    style_epoch: u64,
) -> LayoutCacheKey {
    let mut mh = DefaultHasher::new();
    env.viewport_width.to_bits().hash(&mut mh);
    env.viewport_height.to_bits().hash(&mut mh);
    u8::from(matches!(env.color_scheme, ColorScheme::Dark)).hash(&mut mh);
    let mut ah = DefaultHasher::new();
    adopted.hash(&mut ah);
    LayoutCacheKey {
        epoch,
        style_epoch,
        vw: env.viewport_width.to_bits(),
        vh: env.viewport_height.to_bits(),
        media: mh.finish(),
        adopted: ah.finish(),
    }
}

fn store_doc_layout_cache(vm: &mut Vm, doc_id: Option<u32>, entry: DocLayoutEntry) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        if cache.entries.len() >= MAX_LAYOUT_CACHE_DOCS
            && !cache.entries.contains_key(&doc_id)
            && let Some(evict) = cache.entries.keys().next().copied()
        {
            cache.entries.remove(&evict);
        }
        cache.entries.insert(doc_id, entry);
        return;
    }
    let mut cache = DocLayoutCache::default();
    cache.entries.insert(doc_id, entry);
    set_vm_data(vm, cache);
}

/// Remove any cached layout and style state for child document `doc_id`.
pub(super) fn invalidate_doc_layout_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        cache.entries.remove(&Some(doc_id));
    }
}

/// Compute or reuse the cached [`LayoutTree`] and [`StyleMap`] for `doc_id`,
/// calling `f` with the document DOM and fresh layout tree.
pub(crate) fn compute_doc_layout<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &LayoutTree) -> R,
) -> EcmaResult<R> {
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let prev = get_vm_data_mut::<DocLayoutCache>(vm).and_then(|c| c.entries.remove(&doc_id));
    let hit_or_miss = with_doc_dom(vm, doc_id, |state| {
        let key = layout_cache_key(
            &env,
            &adopted,
            state.dom.mutation_epoch(),
            state.dom.style_epoch(),
        );
        if let Some(ref entry) = prev
            && entry.key == key
        {
            let out = f(&state.dom, &entry.layout);
            return prev.map(|e| (e, out));
        }
        let vp = Viewport {
            width: env.viewport_width,
            height: env.viewport_height,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let (mut styles, can_inc) = match prev {
            Some(entry) if entry.key.same_style_inputs(key) => (entry.styles, true),
            _ => (StyleMap::new(), false),
        };
        let (full_dirty, roots) = if doc_id.is_some() {
            let (fd, r) = state.dom.take_style_dirty();
            (fd || !can_inc, r)
        } else {
            let fd = state.dom.is_style_full_dirty() || !can_inc;
            let r = state.dom.style_dirty_roots().to_vec();
            (fd, r)
        };
        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let _ = recompute_styles_incremental_with_extra(
            &state.dom,
            &mut styles,
            &roots,
            full_dirty,
            &env,
            &[],
            &InteractionState::default(),
            &extra,
        );
        let layout = Arc::new(compute_layout(&state.dom, &styles, vp));
        let out = f(&state.dom, &layout);
        Some((
            DocLayoutEntry {
                key,
                styles,
                layout,
            },
            out,
        ))
    });
    match hit_or_miss {
        Ok(Some((entry, out))) => {
            store_doc_layout_cache(vm, doc_id, entry);
            Ok(out)
        }
        Ok(None) => Err(type_error("missing cached layout entry")),
        Err(err) => Err(err),
    }
}
