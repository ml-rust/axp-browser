//! Translation from `ComputedStyle` and `NodeSlot` into `taffy::Style`.

use std::sync::OnceLock;

use skrifa::FontRef;
use taffy::style_helpers::{line as taffy_line, span as taffy_span};
use taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Size};

use crate::css::{
    AlignItems, ComputedStyle, Display, FlexDirection, FlexWrap, GridLine, GridPlacement,
    JustifyContent, Length, Position,
};
use crate::dom::{NodeKind, NodeSlot};
use crate::fonts::{BUNDLED_ORLO_FONTS, resolve_bundled_orlo_font};
use crate::images::DecodedImageCache;

use super::intrinsic::intrinsic_media_size;
use super::taffy_bridge::{
    DEFAULT_CONTROL_HEIGHT, DEFAULT_CONTROL_WIDTH, DEFAULT_TEXT_HEIGHT, finite_or,
};
use super::tree::Viewport;

pub(super) struct FontRefCache<'f> {
    entries: Vec<(usize, usize, Option<FontRef<'f>>)>,
}

impl<'f> FontRefCache<'f> {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(super) fn get_or_parse(&mut self, bytes: &'f [u8]) -> Option<FontRef<'f>> {
        let key = (bytes.as_ptr() as usize, bytes.len());
        if let Some((_, _, cached)) = self
            .entries
            .iter()
            .find(|(ptr, len, _)| *ptr == key.0 && *len == key.1)
        {
            return cached.clone();
        }
        let parsed = FontRef::new(bytes).ok();
        self.entries.push((key.0, key.1, parsed.clone()));
        parsed
    }
}

pub(super) fn cached_bundled_font(style: &ComputedStyle) -> Option<&'static FontRef<'static>> {
    static BUNDLED_REFS: OnceLock<Vec<(&'static [u8], Option<FontRef<'static>>)>> = OnceLock::new();
    let table = BUNDLED_REFS.get_or_init(|| {
        BUNDLED_ORLO_FONTS
            .iter()
            .map(|face| (face.bytes, FontRef::new(face.bytes).ok()))
            .collect()
    });
    let target = resolve_bundled_orlo_font(
        style.font_family.as_deref(),
        style.font_weight,
        style.font_italic,
    );
    table
        .iter()
        .find(|(bytes, _)| std::ptr::eq(bytes.as_ptr(), target.as_ptr()))
        .and_then(|(_, font)| font.as_ref())
}

pub(super) fn is_open_dialog_slot(slot: &NodeSlot) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("dialog") && slot.attr("open").is_some())
}

pub(super) fn is_form_control(slot: &NodeSlot) -> bool {
    matches!(slot.tag(), Some("button" | "input" | "textarea" | "select"))
}

/// Return `true` when `slot` is a single-line collapsed `<select>` control
/// (no `multiple` attribute and `size <= 1` or omitted).
pub(crate) fn is_collapsed_select(slot: &NodeSlot) -> bool {
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
        return false;
    }
    if slot.attr("multiple").is_some() {
        return false;
    }
    let size = slot
        .attr("size")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);
    size <= 1
}

pub(super) fn is_sensitive_slot(slot: &NodeSlot) -> bool {
    if slot.attr("data-axp-sensitive").is_some() {
        return true;
    }
    if let Some(ac) = slot.attr("autocomplete")
        && ac
            .split_ascii_whitespace()
            .any(|tok| tok.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("cc-")))
    {
        return true;
    }
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("password"))
}

pub(super) fn translate_style(
    slot: &NodeSlot,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> taffy::Style {
    let display = match style.display {
        Display::None => taffy::Display::None,
        Display::Flex | Display::TableRow => taffy::Display::Flex,
        Display::Grid => taffy::Display::Grid,
        Display::Block | Display::Inline | Display::Table | Display::TableCell => {
            taffy::Display::Block
        }
    };
    let position = match style.position {
        Position::Absolute | Position::Fixed => taffy::Position::Absolute,
        Position::Static | Position::Relative | Position::Sticky => taffy::Position::Relative,
    };
    let inset = if style.position == Position::Absolute {
        taffy::Rect {
            left: to_lpa(style.left, viewport),
            right: to_lpa(style.right, viewport),
            top: to_lpa(style.top, viewport),
            bottom: to_lpa(style.bottom, viewport),
        }
    } else {
        taffy::Rect::auto()
    };

    let min_height = if is_open_dialog_slot(slot) && style.position == Position::Static {
        LengthPercentageAuto::length(finite_or(viewport.height, 0.0).max(0.0))
    } else {
        to_lpa(style.min_height, viewport)
    };

    let mut out = taffy::Style {
        display,
        position,
        inset,
        size: Size {
            width: resolve_taffy_width(slot, style, viewport, images, base_url),
            height: resolve_taffy_height(slot, style, viewport, images, base_url),
        },
        min_size: Size {
            width: to_lpa(style.min_width, viewport),
            height: min_height,
        },
        max_size: Size {
            width: to_lpa(style.max_width, viewport),
            height: to_lpa(style.max_height, viewport),
        },
        grid_column: map_grid_placement(style.grid_column),
        grid_row: map_grid_placement(style.grid_row),
        ..Default::default()
    };
    apply_box_edges(&mut out, style);
    apply_flex_grid_style(&mut out, style, parent_display, viewport);
    out
}

fn margin_edge_to_lpa(px: f32, is_auto: bool) -> LengthPercentageAuto {
    if is_auto {
        LengthPercentageAuto::auto()
    } else {
        LengthPercentageAuto::length(finite_or(px, 0.0))
    }
}

fn apply_box_edges(out: &mut taffy::Style, style: &ComputedStyle) {
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    out.margin = taffy::Rect {
        left: margin_edge_to_lpa(style.margin.left, style.margin_auto.left),
        right: margin_edge_to_lpa(style.margin.right, style.margin_auto.right),
        top: margin_edge_to_lpa(style.margin.top, style.margin_auto.top),
        bottom: margin_edge_to_lpa(style.margin.bottom, style.margin_auto.bottom),
    };
    out.padding = taffy::Rect {
        left: LengthPercentage::length(finite_or(style.padding.left, 0.0).max(0.0)),
        right: LengthPercentage::length(finite_or(style.padding.right, 0.0).max(0.0)),
        top: LengthPercentage::length(finite_or(style.padding.top, 0.0).max(0.0)),
        bottom: LengthPercentage::length(finite_or(style.padding.bottom, 0.0).max(0.0)),
    };
    out.border = taffy::Rect {
        left: LengthPercentage::length(bw),
        right: LengthPercentage::length(bw),
        top: LengthPercentage::length(bw),
        bottom: LengthPercentage::length(bw),
    };
}

fn apply_flex_grid_style(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    viewport: Viewport,
) {
    out.flex_direction = if style.display == Display::TableRow {
        taffy::FlexDirection::Row
    } else {
        match style.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        }
    };
    out.flex_wrap = match style.flex_wrap {
        FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
        FlexWrap::Wrap => taffy::FlexWrap::Wrap,
    };
    out.justify_content = map_justify_content(style.justify_content);
    out.align_items = map_align_items(style.align_items);
    out.flex_grow = if parent_display == Some(Display::TableRow) && style.width == Length::Auto {
        1.0
    } else {
        finite_or(style.flex_grow, 0.0).max(0.0)
    };
    out.flex_shrink = finite_or(style.flex_shrink, 1.0).max(0.0);
    out.flex_basis = match style.flex_basis {
        Length::Auto => Dimension::auto(),
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, .. } => Dimension::length(px.max(0.0)),
        other => Dimension::length(
            other
                .resolve_viewport_px(viewport.width, viewport.height)
                .unwrap_or(0.0)
                .max(0.0),
        ),
    };

    let col_gap = if style.column_gap > 0.0 {
        style.column_gap
    } else {
        style.gap
    };
    let row_gap = if style.row_gap > 0.0 {
        style.row_gap
    } else {
        style.gap
    };
    out.gap = Size {
        width: LengthPercentage::length(finite_or(col_gap, 0.0).max(0.0)),
        height: LengthPercentage::length(finite_or(row_gap, 0.0).max(0.0)),
    };
    out.grid_template_columns =
        super::taffy_tracks::translate_tracks(style.grid_template_columns());
    out.grid_template_rows = super::taffy_tracks::translate_tracks(style.grid_template_rows());
}

fn map_justify_content(value: JustifyContent) -> taffy::JustifyContent {
    match value {
        JustifyContent::FlexStart => taffy::JustifyContent::FLEX_START,
        JustifyContent::Center => taffy::JustifyContent::CENTER,
        JustifyContent::FlexEnd => taffy::JustifyContent::FLEX_END,
        JustifyContent::SpaceBetween => taffy::JustifyContent::SPACE_BETWEEN,
        JustifyContent::SpaceAround => taffy::JustifyContent::SPACE_AROUND,
        JustifyContent::SpaceEvenly => taffy::JustifyContent::SPACE_EVENLY,
    }
}

fn map_align_items(value: AlignItems) -> taffy::AlignItems {
    match value {
        AlignItems::Stretch => taffy::AlignItems::STRETCH,
        AlignItems::FlexStart => taffy::AlignItems::FLEX_START,
        AlignItems::Center => taffy::AlignItems::CENTER,
        AlignItems::FlexEnd => taffy::AlignItems::FLEX_END,
    }
}

fn resolve_taffy_width(
    slot: &NodeSlot,
    style: &ComputedStyle,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Dimension {
    match style.width {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::length((viewport.width * pct / 100.0 + px).max(0.0)),
        Length::Auto => {
            if matches!(slot.kind, NodeKind::Document) {
                Dimension::length(viewport.width.max(1.0))
            } else if let Some((w, _)) = intrinsic_media_size(slot, images, base_url) {
                Dimension::length(w)
            } else if style.display == Display::Inline && is_form_control(slot) {
                Dimension::length(DEFAULT_CONTROL_WIDTH)
            } else {
                Dimension::auto()
            }
        }
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn resolve_taffy_height(
    slot: &NodeSlot,
    style: &ComputedStyle,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Dimension {
    match style.height {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct: 0.0 } => Dimension::length(px.max(0.0)),
        Length::Calc { px, pct } => {
            Dimension::length((viewport.height * pct / 100.0 + px).max(0.0))
        }
        Length::Auto => match &slot.kind {
            NodeKind::Document => Dimension::length(viewport.height.max(1.0)),
            NodeKind::Text(_) | NodeKind::CDataSection(_) => Dimension::auto(),
            NodeKind::Element { .. } if intrinsic_media_size(slot, images, base_url).is_some() => {
                Dimension::length(
                    intrinsic_media_size(slot, images, base_url).map_or(0.0, |(_, h)| h),
                )
            }
            NodeKind::Element { .. } if is_form_control(slot) => {
                Dimension::length(DEFAULT_CONTROL_HEIGHT)
            }
            _ if slot.children.is_empty()
                && slot.shadow_root.is_none()
                && (style.border_width > 0.0
                    || style.background.is_some()
                    || style.background_gradient.is_some()) =>
            {
                Dimension::length(DEFAULT_TEXT_HEIGHT)
            }
            _ => Dimension::auto(),
        },
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn map_grid_placement(placement: GridPlacement) -> taffy::Line<taffy::GridPlacement> {
    taffy::Line {
        start: map_grid_line(placement.start),
        end: map_grid_line(placement.end),
    }
}

fn map_grid_line(gl: GridLine) -> taffy::GridPlacement {
    match gl {
        GridLine::Auto => taffy::GridPlacement::Auto,
        GridLine::Line(n) => taffy_line(n),
        GridLine::Span(n) => taffy_span(n),
    }
}

fn to_lpa(len: Length, viewport: Viewport) -> LengthPercentageAuto {
    match len {
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(px) => LengthPercentageAuto::length(px),
        Length::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
        Length::Calc { px, .. } => LengthPercentageAuto::length(px),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length),
    }
}
