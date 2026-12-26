//! Case-insensitive in-page text search (`Ctrl+F`) with bounding highlight rectangles.

use std::borrow::Cow;

use axp_browser_ipc::WireRect;

use crate::css::{Display, MediaEnv, Visibility, compute_styles_with_state};
use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::layout::{LayoutTree, compute_layout_with_fonts};

use super::renderer::CoreRenderer;

const MAX_HIGHLIGHT_RECTS: usize = 512;

/// Result of running a Find-in-Page search against a rendered frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FindInPageResult {
    /// Original query string searched.
    pub query: String,
    /// Total number of case-insensitive matches found.
    pub match_count: usize,
    /// Active 0-based match index (`0` when `match_count == 0`).
    pub active_index: usize,
    /// Bounding highlight rectangles in document layout coordinates.
    pub highlight_rects: Vec<WireRect>,
}

impl CoreRenderer {
    /// Search visible rendered text nodes in `frame_id` for `query` (case-insensitive)
    /// and return match count, active index, and bounding highlight rectangles.
    pub fn find_in_page(
        &self,
        frame_id: u64,
        query: &str,
        active_index: usize,
    ) -> Result<FindInPageResult, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;

        let trimmed = query;
        if trimmed.is_empty() {
            return Ok(FindInPageResult {
                query: String::new(),
                match_count: 0,
                active_index: 0,
                highlight_rects: Vec::new(),
            });
        }

        let needle = trimmed.to_ascii_lowercase();
        let styles = if frame.styles_dirty {
            let interaction = frame.interaction_state();
            Cow::Owned(compute_styles_with_state(
                &frame.dom,
                &MediaEnv::default(),
                &frame.cosmetic_selectors,
                &interaction,
            ))
        } else {
            Cow::Borrowed(&frame.styles)
        };
        let layout = if frame.styles_dirty || frame.layout_dirty {
            Cow::Owned(compute_layout_with_fonts(
                &frame.dom,
                &styles,
                frame.viewport,
                &frame.font_faces,
            ))
        } else {
            Cow::Borrowed(&frame.layout)
        };
        let mut rects = Vec::new();
        let mut match_count = 0usize;
        collect_text_matches(
            &frame.dom,
            &styles,
            &layout,
            frame.dom.document_slot(),
            &needle,
            false,
            &mut rects,
            &mut match_count,
            0,
        );

        let resolved_active = if match_count == 0 {
            0
        } else {
            active_index % match_count
        };

        Ok(FindInPageResult {
            query: trimmed.to_owned(),
            match_count,
            active_index: resolved_active,
            highlight_rects: rects,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_text_matches(
    dom: &SlabDom,
    styles: &crate::css::StyleMap,
    layout: &LayoutTree,
    slot_idx: u32,
    needle_lower: &str,
    ancestor_hidden: bool,
    out: &mut Vec<WireRect>,
    match_count: &mut usize,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };

    let mut is_hidden = ancestor_hidden;
    if let Some(style) = styles.get(&slot_idx) {
        if style.display == Display::None {
            return;
        }
        is_hidden = style.visibility == Visibility::Hidden;
    }

    if let NodeKind::Element { tag } = &slot.kind
        && (tag.eq_ignore_ascii_case("head")
            || tag.eq_ignore_ascii_case("script")
            || tag.eq_ignore_ascii_case("style")
            || tag.eq_ignore_ascii_case("noscript"))
    {
        return;
    }

    if let NodeKind::Text(text) = &slot.kind {
        if !is_hidden {
            match_in_text_node(layout, slot_idx, text, needle_lower, out, match_count);
        }
        return;
    }

    for &child in &slot.children {
        collect_text_matches(
            dom,
            styles,
            layout,
            child,
            needle_lower,
            is_hidden,
            out,
            match_count,
            depth.saturating_add(1),
        );
    }
}

fn match_in_text_node(
    layout: &LayoutTree,
    slot_idx: u32,
    text: &str,
    needle_lower: &str,
    out: &mut Vec<WireRect>,
    match_count: &mut usize,
) {
    if text.is_empty() || needle_lower.is_empty() {
        return;
    }
    let haystack_lower = text.to_ascii_lowercase();
    let total_chars = haystack_lower.chars().count().max(1) as f32;
    let needle_chars = needle_lower.chars().count() as f32;
    let Some(node_box) = layout.get(slot_idx) else {
        return;
    };
    let rect = node_box.bounds;
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }

    let mut search_from = 0usize;
    while let Some(rel_byte) = haystack_lower[search_from..].find(needle_lower) {
        let start_byte = search_from + rel_byte;
        *match_count = match_count.saturating_add(1);
        if out.len() < MAX_HIGHLIGHT_RECTS {
            let start_char = haystack_lower[..start_byte].chars().count() as f32;
            let x = rect.x + (start_char / total_chars) * rect.width;
            let width = ((needle_chars / total_chars) * rect.width).max(4.0);
            out.push(WireRect {
                x: x.max(0.0).round() as u32,
                y: rect.y.max(0.0).round() as u32,
                width: width.max(1.0).round() as u32,
                height: rect.height.max(1.0).round() as u32,
            });
        }
        let step = needle_lower.len().max(1);
        search_from = start_byte.saturating_add(step);
        if search_from >= haystack_lower.len() {
            break;
        }
    }
}
