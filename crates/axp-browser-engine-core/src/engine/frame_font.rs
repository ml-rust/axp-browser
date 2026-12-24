//! Document-level fallback font style extraction from `body`/`html`/`:root`.

use crate::dom::SlabDom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DocumentFontStyle {
    pub(super) family: Option<String>,
    pub(super) weight: u16,
    pub(super) italic: bool,
}

#[derive(Debug, Default)]
struct PartialFontStyle {
    family: Option<String>,
    weight: Option<u16>,
    italic: Option<bool>,
}

impl PartialFontStyle {
    fn fill_from(&mut self, fallback: Self) {
        if self.family.is_none() {
            self.family = fallback.family;
        }
        if self.weight.is_none() {
            self.weight = fallback.weight;
        }
        if self.italic.is_none() {
            self.italic = fallback.italic;
        }
    }
}

pub(super) fn primary_document_font_style(dom: &SlabDom) -> DocumentFontStyle {
    let mut style = element_inline_font_style(dom, "body");
    style.fill_from(stylesheet_font_style(dom, "body"));
    style.fill_from(element_inline_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, ":root"));
    DocumentFontStyle {
        family: style.family,
        weight: style.weight.unwrap_or(400),
        italic: style.italic.unwrap_or(false),
    }
}

fn element_inline_font_style(dom: &SlabDom, tag: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    if let Some(decls) = dom
        .iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .and_then(|slot| slot.attr("style"))
    {
        extract_font_decls(decls, &mut out);
    }
    out
}

fn stylesheet_font_style(dom: &SlabDom, target_selector: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            continue;
        }
        let css = dom.text_content(slot.slot_index);
        extract_rule_font_style(&css, target_selector, &mut out);
    }
    out
}

fn extract_rule_font_style(css: &str, target_selector: &str, out: &mut PartialFontStyle) {
    let mut rest = css;
    while let Some((prelude, after_open)) = rest.split_once('{') {
        let Some((body, after_close)) = after_open.split_once('}') else {
            break;
        };
        rest = after_close;
        let matches_target = prelude
            .split(',')
            .any(|sel| sel.trim().eq_ignore_ascii_case(target_selector));
        if matches_target {
            extract_font_decls(body, out);
        }
    }
}

fn extract_font_decls(decls: &str, out: &mut PartialFontStyle) {
    for decl in decls.split(';') {
        let Some((prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        if prop.eq_ignore_ascii_case("font-family") {
            if let Some(family) = parse_primary_font_family(raw_val) {
                out.family = Some(family);
            }
        } else if prop.eq_ignore_ascii_case("font-weight") {
            if let Some(weight) = parse_font_weight(raw_val) {
                out.weight = Some(weight);
            }
        } else if prop.eq_ignore_ascii_case("font-style")
            && let Some(italic) = parse_font_style(raw_val)
        {
            out.italic = Some(italic);
        }
    }
}

fn parse_primary_font_family(raw_val: &str) -> Option<String> {
    let without_important = strip_css_important(raw_val.trim());
    let first = without_important.split(',').next()?.trim();
    let unquoted = first
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| first.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(first)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = strip_css_important(raw_val.trim()).trim();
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

fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = strip_css_important(raw_val.trim())
        .split_ascii_whitespace()
        .next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

fn strip_css_important(value: &str) -> &str {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
    {
        return before.trim_end();
    }
    trimmed
}

#[cfg(target_os = "linux")]
pub(super) fn find_font_in_slab<'a>(
    slab: &'a axp_browser_ipc::SharedFontSlab,
    family_list: &str,
    weight: u16,
    italic: bool,
) -> Option<&'a [u8]> {
    use crate::fonts::canonical_generic_orlo_family;
    let normalized_weight = if weight >= 600 { 700 } else { 400 };
    for raw_candidate in family_list.split(',') {
        let trimmed = raw_candidate.trim();
        let candidate = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if candidate.is_empty() {
            continue;
        }
        if let Some(bytes) = slab.find_font(candidate, weight, italic) {
            return Some(bytes);
        }
        if let Some(mapped) = canonical_generic_orlo_family(candidate)
            && let Some(bytes) = slab
                .find_font(mapped, weight, italic)
                .or_else(|| slab.find_font(mapped, normalized_weight, italic))
                .or_else(|| {
                    italic
                        .then(|| slab.find_font(mapped, normalized_weight, false))
                        .flatten()
                })
        {
            return Some(bytes);
        }
    }
    None
}
