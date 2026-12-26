//! User-agent default element styles, font descriptors, and HTML `dir` resolution.

use crate::dom::NodeSlot;
use crate::text_shaping::TextDirection;

use super::types::{ComputedStyle, Display};

pub(super) fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = raw_val.trim();
    if value.eq_ignore_ascii_case("bold") || value.eq_ignore_ascii_case("bolder") {
        return Some(700);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if value.eq_ignore_ascii_case("lighter") {
        return Some(300);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|weight| (100..=900).contains(weight))
}

pub(super) fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = raw_val.split_ascii_whitespace().next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

pub(super) fn parse_font_stretch(raw_val: &str) -> Option<f32> {
    let tok = raw_val.trim();
    let lower = tok.to_ascii_lowercase();
    let pct = match lower.as_str() {
        "ultra-condensed" => 50.0,
        "extra-condensed" => 62.5,
        "condensed" => 75.0,
        "semi-condensed" => 87.5,
        "normal" => 100.0,
        "semi-expanded" => 112.5,
        "expanded" => 125.0,
        "extra-expanded" => 150.0,
        "ultra-expanded" => 200.0,
        other => other.strip_suffix('%')?.trim().parse::<f32>().ok()?,
    };
    pct.is_finite().then_some(pct.clamp(50.0, 200.0))
}

pub(super) fn parse_html_dir_attr(slot: &NodeSlot) -> Option<Option<TextDirection>> {
    let dir = slot.attr("dir")?.trim();
    if dir.eq_ignore_ascii_case("rtl") {
        Some(Some(TextDirection::Rtl))
    } else if dir.eq_ignore_ascii_case("ltr") {
        Some(Some(TextDirection::Ltr))
    } else if dir.eq_ignore_ascii_case("auto") {
        Some(None)
    } else {
        None
    }
}

pub(super) fn ua_default_style(
    tag: &str,
    slot: &NodeSlot,
    parent_style: &ComputedStyle,
) -> (ComputedStyle, bool) {
    let display = match tag {
        "head" | "script" | "style" | "meta" | "link" | "title" | "noscript" | "template" => {
            Display::None
        }
        "dialog" => {
            if slot.attr("open").is_some() {
                Display::Block
            } else {
                Display::None
            }
        }
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "span" | "a" | "em" | "strong" | "b" | "i" | "cite" | "var" | "code" | "label"
        | "small" | "sub" | "sup" | "input" | "button" | "textarea" | "select" => Display::Inline,
        _ => Display::Block,
    };
    let font_weight = match tag {
        "b" | "strong" | "th" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => 700,
        _ => parent_style.font_weight,
    };
    let font_italic = match tag {
        "i" | "em" | "cite" | "var" => true,
        _ => parent_style.font_italic,
    };
    let html_dir = parse_html_dir_attr(slot);
    let (direction, direction_set) = match html_dir {
        Some(dir) => (dir, true),
        None => (parent_style.direction, false),
    };
    (
        ComputedStyle {
            display,
            font_family: parent_style.font_family.clone(),
            font_weight,
            font_italic,
            font_stretch: parent_style.font_stretch,
            direction,
            ..ComputedStyle::default()
        },
        direction_set,
    )
}
