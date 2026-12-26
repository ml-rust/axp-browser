//! CSS rule, selector, declaration, and value parsing backed by `cssparser`.

use std::borrow::Cow;
use std::sync::Arc;

use cssparser::{ParseError, Parser, Token};

use crate::font_face::FontFaceRegistry;

use super::at_rules::{LayerRegistry, MediaEnv, join_layer_name, media_query_matches};
use super::at_rules_ext::{
    ContainerQuery, ImportRule, ScopeRule, eval_supports_query, parse_container_prelude,
    parse_import_rule, parse_scope_prelude,
};
use super::color::parse_color_with_current;
use super::flex_grid::{apply_flex_grid_declaration, split_top_level_whitespace};
use super::nesting::{resolve_nested_selector, split_style_block};
pub(super) use super::parser_edges::parse_px;
use super::parser_edges::{
    apply_border_shorthand, clamp_non_negative_edges, parse_box_edges, parse_margin_edges,
    parse_margin_side,
};
use super::property_registry::PropertyRegistry;
use super::selector::parse_selector_list;
use super::style_map::FxHashMap;
use super::types::{
    ComputedStyle, Cursor, Declaration, Display, Float, InheritedFlags, Length, Position,
    StyleRule, TextTransform, Visibility, WhiteSpace,
};
use super::values::{
    parse_border_radii, parse_box_shadow, parse_linear_gradient, parse_math_length,
    parse_transform, parse_viewport_length, split_top_level_commas,
};
use super::values_ext::{SafeAreaInsets, resolve_env_references, resolve_image_set};

const MAX_AT_RULE_DEPTH: usize = 16;

pub(super) struct ParseContext<'a> {
    pub(super) env: &'a MediaEnv,
    pub(super) layers: &'a mut LayerRegistry,
    pub(super) properties: &'a mut PropertyRegistry,
    pub(super) font_faces: &'a mut FontFaceRegistry,
    pub(super) imports: &'a mut Vec<ImportRule>,
    pub(super) out: &'a mut Vec<StyleRule>,
    pub(super) next_order: &'a mut usize,
    pub(super) string_pool: FxHashMap<Arc<str>, ()>,
}

fn intern_arc_str(pool: &mut FxHashMap<Arc<str>, ()>, s: &str) -> Arc<str> {
    if let Some((existing, ())) = pool.get_key_value(s) {
        return Arc::clone(existing);
    }
    let shared: Arc<str> = Arc::from(s);
    pool.insert(Arc::clone(&shared), ());
    shared
}

#[derive(Clone)]
struct RuleContext {
    layer_prefix: Option<String>,
    layer_rank: Option<usize>,
    container_query: Option<ContainerQuery>,
    scope: Option<ScopeRule>,
    depth: usize,
}

pub(super) fn parse_stylesheet(css: &str, ctx: &mut ParseContext<'_>) {
    let root_rule_ctx = RuleContext {
        layer_prefix: None,
        layer_rank: None,
        container_query: None,
        scope: None,
        depth: 0,
    };
    parse_stylesheet_inner(css, ctx, &root_rule_ctx);
}

fn parse_stylesheet_inner(css: &str, ctx: &mut ParseContext<'_>, rule_ctx: &RuleContext) {
    if rule_ctx.depth > MAX_AT_RULE_DEPTH {
        return;
    }
    let mut parser = Parser::new(css);

    while !parser.is_exhausted() {
        parser.skip_whitespace();
        if parser.is_exhausted() {
            break;
        }
        let prelude_start = parser.position();
        let mut at_keyword: Option<String> = None;
        let mut found_block = false;

        loop {
            match parser.next() {
                Ok(Token::AtKeyword(kw)) if at_keyword.is_none() => {
                    at_keyword = Some(kw.to_ascii_lowercase());
                }
                Ok(Token::CurlyBracketBlock) => {
                    found_block = true;
                    break;
                }
                Ok(Token::Semicolon) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }

        let raw_prelude = parser.slice_from(prelude_start);
        let prelude = raw_prelude.trim_end_matches(['{', ';']).trim();

        if !found_block {
            handle_at_rule_statement(at_keyword.as_deref(), prelude, ctx, rule_ctx);
            continue;
        }

        let block_text = parser
            .parse_nested_block(|nested| {
                let block_start = nested.position();
                while nested.next().is_ok() {}
                Ok::<_, ParseError<()>>(nested.slice_from(block_start).to_owned())
            })
            .unwrap_or_default();

        if let Some(kw) = at_keyword.as_deref() {
            handle_at_rule_block(kw, prelude, &block_text, ctx, rule_ctx);
            continue;
        }

        emit_style_rule(prelude, &block_text, ctx, rule_ctx);
    }
}

fn handle_at_rule_statement(
    kw: Option<&str>,
    prelude: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    match kw {
        Some("layer") => {
            let rest = strip_at_keyword(prelude, "layer");
            ctx.layers
                .register_list(rest, rule_ctx.layer_prefix.as_deref());
        }
        Some("import") => {
            let rest = strip_at_keyword(prelude, "import");
            if let Some(import_rule) = parse_import_rule(rest) {
                ctx.imports.push(import_rule);
            }
        }
        _ => {}
    }
}

fn emit_style_rule(
    selector_str: &str,
    block_text: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    let (direct_decls, nested_blocks) = split_style_block(block_text);
    let decls = parse_declaration_list_pooled(&direct_decls, &mut ctx.string_pool);
    if !decls.is_empty() {
        let decls: Arc<[Declaration]> = Arc::from(decls);
        let selector_list = parse_selector_list(selector_str);
        for selector in selector_list.selectors {
            ctx.out.push(StyleRule {
                selector: Arc::new(selector),
                declarations: Arc::clone(&decls),
                layer_rank: rule_ctx.layer_rank,
                container_query: rule_ctx.container_query.clone(),
                scope: rule_ctx.scope.clone(),
                order: *ctx.next_order,
            });
            *ctx.next_order = ctx.next_order.saturating_add(1);
        }
    }
    if nested_blocks.is_empty() || rule_ctx.depth >= MAX_AT_RULE_DEPTH {
        return;
    }
    let mut nested_ctx = rule_ctx.clone();
    nested_ctx.depth = rule_ctx.depth.saturating_add(1);
    for (nested_prelude, nested_body) in nested_blocks {
        if let Some(after_at) = nested_prelude.strip_prefix('@') {
            let kw = after_at
                .split(|c: char| c.is_ascii_whitespace() || c == '(')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let wrapped = format!("{selector_str} {{ {nested_body} }}");
            handle_at_rule_block(&kw, &nested_prelude, &wrapped, ctx, &nested_ctx);
        } else {
            let flat_sel = resolve_nested_selector(selector_str, &nested_prelude);
            emit_style_rule(&flat_sel, &nested_body, ctx, &nested_ctx);
        }
    }
}

fn handle_at_rule_block(
    kw: &str,
    prelude: &str,
    block_text: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    let mut next_ctx = rule_ctx.clone();
    next_ctx.depth = rule_ctx.depth.saturating_add(1);
    match kw {
        "media" => {
            let query = strip_at_keyword(prelude, "media");
            if media_query_matches(query, ctx.env) {
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "supports" => {
            let query = strip_at_keyword(prelude, "supports");
            if eval_supports_query(query) {
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "container" => {
            let query = strip_at_keyword(prelude, "container");
            if let Some(parsed) = parse_container_prelude(query) {
                next_ctx.container_query = Some(parsed);
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "scope" => {
            let scope_prelude = strip_at_keyword(prelude, "scope");
            if let Some(parsed) = parse_scope_prelude(scope_prelude) {
                next_ctx.scope = Some(parsed);
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "font-face" => {
            let _ = ctx.font_faces.register_from_block(block_text);
        }
        "property" => {
            let prop_name = strip_at_keyword(prelude, "property");
            let _ = ctx.properties.parse_and_register(prop_name, block_text);
        }
        "layer" => {
            let name = strip_at_keyword(prelude, "layer").trim();
            if name.is_empty() {
                next_ctx.layer_prefix = None;
                next_ctx.layer_rank = Some(ctx.layers.register_anon());
            } else {
                let full = join_layer_name(rule_ctx.layer_prefix.as_deref(), name);
                let rank = ctx.layers.register_named(&full);
                next_ctx.layer_prefix = Some(full);
                next_ctx.layer_rank = Some(rank);
            }
            parse_stylesheet_inner(block_text, ctx, &next_ctx);
        }
        _ => {}
    }
}

fn strip_at_keyword<'a>(prelude: &'a str, kw: &str) -> &'a str {
    let trimmed = prelude.trim_start();
    let Some(after_at) = trimmed.strip_prefix('@') else {
        return trimmed;
    };
    if after_at.len() >= kw.len()
        && after_at
            .get(..kw.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kw))
    {
        after_at[kw.len()..].trim()
    } else {
        trimmed
    }
}

pub(super) fn parse_declaration_list(css: &str) -> Vec<Declaration> {
    let mut pool = FxHashMap::default();
    parse_declaration_list_pooled(css, &mut pool)
}

pub(super) fn parse_declaration_list_pooled(
    css: &str,
    pool: &mut FxHashMap<Arc<str>, ()>,
) -> Vec<Declaration> {
    let mut parser = Parser::new(css);
    let mut decls = Vec::new();

    while !parser.is_exhausted() {
        parser.skip_whitespace();
        let Ok(Token::Ident(name)) = parser.next() else {
            consume_until_semicolon(&mut parser);
            continue;
        };
        let property = if name.starts_with("--") {
            intern_arc_str(pool, name)
        } else if name.bytes().any(|b| b.is_ascii_uppercase()) {
            intern_arc_str(pool, &name.to_ascii_lowercase())
        } else {
            intern_arc_str(pool, name)
        };
        if !matches!(parser.next(), Ok(Token::Colon)) {
            consume_until_semicolon(&mut parser);
            continue;
        }
        let val_start = parser.position();
        loop {
            match parser.next() {
                Ok(Token::Semicolon) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let raw_val = parser.slice_from(val_start);
        let (cleaned, important) = strip_important(raw_val.trim_end_matches(';').trim());
        if !cleaned.is_empty() {
            let has_var = super::custom_props::contains_var_call(cleaned);
            let value = intern_arc_str(pool, cleaned);
            let normalized_value = if has_var || property.starts_with("--") {
                intern_arc_str(pool, "")
            } else if cleaned.contains("env(") || cleaned.contains("ENV(") {
                let resolved = resolve_env_references(cleaned, SafeAreaInsets::default());
                intern_arc_str(pool, &resolved.trim().to_ascii_lowercase())
            } else if cleaned.bytes().any(|b| b.is_ascii_uppercase()) {
                intern_arc_str(pool, &cleaned.trim().to_ascii_lowercase())
            } else {
                Arc::clone(&value)
            };
            decls.push(Declaration {
                property,
                value,
                normalized_value,
                important,
                has_var,
            });
        }
    }
    decls
}

fn strip_important(value: &str) -> (&str, bool) {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
    {
        return (before.trim_end(), true);
    }
    (trimmed, false)
}

fn consume_until_semicolon(parser: &mut Parser<'_>) {
    loop {
        match parser.next() {
            Ok(Token::Semicolon) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

pub(super) fn apply_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
) {
    let env_resolved = if value.contains("env(") || value.contains("ENV(") {
        Cow::Owned(resolve_env_references(value, SafeAreaInsets::default()))
    } else {
        Cow::Borrowed(value)
    };
    let trimmed = env_resolved.trim();
    if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
        apply_declaration_normalized(style, flags, property, &trimmed.to_ascii_lowercase());
    } else {
        apply_declaration_normalized(style, flags, property, trimmed);
    }
}

pub(super) fn apply_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    v: &str,
) {
    match property {
        "display" => style.display = parse_display(v, style.display),
        "visibility" => {
            style.visibility = match v {
                "hidden" | "collapse" => Visibility::Hidden,
                _ => Visibility::Visible,
            };
            flags.visibility_set = true;
        }
        "opacity" => {
            if let Some(pct) = v.strip_suffix('%') {
                if let Ok(num) = pct.trim().parse::<f32>()
                    && num.is_finite()
                {
                    style.opacity = (num / 100.0).clamp(0.0, 1.0);
                }
            } else if let Ok(num) = v.parse::<f32>()
                && num.is_finite()
            {
                style.opacity = num.clamp(0.0, 1.0);
            }
        }
        "position" => style.position = parse_position(v, style.position),
        "z-index" => style.z_index = (v != "auto").then(|| v.parse::<i32>().ok()).flatten(),
        "pointer-events" => {
            style.pointer_events_none = v == "none";
            flags.pointer_events_set = true;
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            style.overflow_hidden = v.contains("hidden") || v.contains("clip");
        }
        "text-overflow" => {
            style.text_overflow_ellipsis = v == "ellipsis";
        }
        "width" => style.width = clamp_non_negative_length(parse_length(v)),
        "height" => style.height = clamp_non_negative_length(parse_length(v)),
        "top" => style.top = parse_length(v),
        "right" => style.right = parse_length(v),
        "bottom" => style.bottom = parse_length(v),
        "left" => style.left = parse_length(v),
        "margin" => {
            let (edges, auto_flags) = parse_margin_edges(v);
            style.margin = edges;
            style.margin_auto = auto_flags;
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            apply_margin_side(style, property, v);
        }
        "padding" => style.padding = clamp_non_negative_edges(parse_box_edges(v)),
        "padding-top" => style.padding.top = parse_px(v).max(0.0),
        "padding-right" => style.padding.right = parse_px(v).max(0.0),
        "padding-bottom" => style.padding.bottom = parse_px(v).max(0.0),
        "padding-left" => style.padding.left = parse_px(v).max(0.0),
        "background"
        | "background-image"
        | "background-color"
        | "border-color"
        | "border-width"
        | "border-radius"
        | "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius"
        | "box-shadow"
        | "border" => apply_decoration_declaration(style, property, v),
        "color" => {
            if let Some(color) = parse_color_with_current(v, style.color) {
                style.color = Some(color);
                flags.color_set = true;
            }
        }
        "font-size" => {
            let px = parse_px(v);
            if px > 0.0 {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "white-space" | "float" | "text-transform" | "cursor" | "-webkit-text-security" => {
            apply_text_presentation_decl(style, flags, property, v);
        }
        "isolation" => style.isolation_isolate = v == "isolate",
        "transform" => {
            style.has_transform = v != "none";
            style.transform = parse_transform(v, parse_px);
        }
        "filter" => style.has_filter = v != "none",
        "clip-path" => style.has_clip_path = v != "none",
        "contain" => {
            style.contain_paint =
                v.contains("paint") || v.contains("strict") || v.contains("content");
        }
        _ => apply_flex_grid_declaration(style, property, v),
    }
}

fn apply_margin_side(style: &mut ComputedStyle, property: &str, v: &str) {
    let (px, is_auto) = parse_margin_side(v);
    let (dst, flag) = match property {
        "margin-top" => (&mut style.margin.top, &mut style.margin_auto.top),
        "margin-right" => (&mut style.margin.right, &mut style.margin_auto.right),
        "margin-bottom" => (&mut style.margin.bottom, &mut style.margin_auto.bottom),
        _ => (&mut style.margin.left, &mut style.margin_auto.left),
    };
    *dst = px;
    *flag = is_auto;
}

fn apply_text_presentation_decl(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    v: &str,
) {
    match property {
        "white-space" => {
            if let Some(ws) = WhiteSpace::parse(v) {
                style.white_space = ws;
                flags.white_space_set = true;
            }
        }
        "float" => {
            if let Some(fl) = Float::parse(v) {
                style.float = fl;
            }
        }
        "text-transform" => {
            if let Some(tt) = TextTransform::parse(v) {
                style.text_transform = tt;
                flags.text_transform_set = true;
            }
        }
        "cursor" => {
            if let Some(cur) = parse_cursor(v) {
                style.cursor = cur;
                flags.cursor_set = true;
            }
        }
        "-webkit-text-security" => {
            style.webkit_text_security = v != "none";
            flags.text_security_set = true;
        }
        _ => {}
    }
}

/// Resolve an `image-set(...)` URL candidate from a CSS `background` or `background-image` value.
#[allow(dead_code)]
pub(super) fn resolve_background_image_set(value: &str, device_pixel_ratio: f32) -> Option<String> {
    resolve_image_set(value, device_pixel_ratio)
}

fn apply_decoration_declaration(style: &mut ComputedStyle, property: &str, v: &str) {
    match property {
        "background" => apply_background_shorthand(style, v),
        "background-image" => {
            if v == "none" {
                style.background_gradient = None;
            } else if let Some(grad) =
                parse_linear_gradient(v, |c| parse_color_with_current(c, style.color))
            {
                style.background_gradient = Some(grad);
            }
        }
        "background-color" => {
            if v == "currentcolor" {
                style.background = style.color;
            } else if let Some(color) = parse_color_with_current(v, style.color) {
                style.background = Some(color);
            }
        }
        "border-color" => {
            if v == "currentcolor" {
                style.border_color = style.color;
            } else if let Some(color) = parse_color_with_current(v, style.color) {
                style.border_color = Some(color);
            }
        }
        "border-width" => style.border_width = parse_px(v).max(0.0),
        "border-radius" => {
            let radii = parse_border_radii(v, parse_px);
            style.border_radii = radii;
            style.border_radius = radii.top_left;
        }
        "border-top-left-radius" => {
            let r = parse_px(v).max(0.0);
            style.border_radii.top_left = r;
            style.border_radius = r;
        }
        "border-top-right-radius" => style.border_radii.top_right = parse_px(v).max(0.0),
        "border-bottom-right-radius" => style.border_radii.bottom_right = parse_px(v).max(0.0),
        "border-bottom-left-radius" => style.border_radii.bottom_left = parse_px(v).max(0.0),
        "box-shadow" => {
            let tokens = split_top_level_whitespace(v);
            style.box_shadow = parse_box_shadow(v, &tokens, parse_px, |c| {
                parse_color_with_current(c, style.color)
            });
        }
        "border" => apply_border_shorthand(style, v),
        _ => {}
    }
}

fn apply_background_shorthand(style: &mut ComputedStyle, v: &str) {
    if v == "none" {
        style.background = None;
        style.background_gradient = None;
        return;
    }
    if v == "currentcolor" {
        style.background = style.color;
        style.background_gradient = None;
        return;
    }
    if let Some(grad) = parse_linear_gradient(v, |c| parse_color_with_current(c, style.color)) {
        style.background_gradient = Some(grad);
        style.background = None;
        return;
    }
    if let Some(color) = parse_color_with_current(v, style.color) {
        style.background = Some(color);
        style.background_gradient = None;
        return;
    }
    let mut found_color = None;
    let mut found_grad = None;
    let mut found_image = false;
    for layer in split_top_level_commas(v) {
        for token in split_top_level_whitespace(layer) {
            if found_grad.is_none()
                && let Some(grad) =
                    parse_linear_gradient(token, |c| parse_color_with_current(c, style.color))
            {
                found_grad = Some(grad);
            } else if token == "currentcolor" {
                found_color = style.color;
            } else if let Some(color) = parse_color_with_current(token, style.color) {
                found_color = Some(color);
            } else if is_background_image_fn(token) {
                found_image = true;
            }
        }
    }
    if found_grad.is_some() || found_color.is_some() || found_image {
        style.background_gradient = found_grad;
        style.background = found_color;
    }
}

fn is_background_image_fn(token: &str) -> bool {
    (token.starts_with("url(") || token.starts_with("image-set(")) && token.ends_with(')')
}

fn parse_display(value: &str, fallback: Display) -> Display {
    match value {
        "none" => Display::None,
        "block" | "list-item" | "flow-root" => Display::Block,
        "inline" | "inline-block" => Display::Inline,
        "flex" | "inline-flex" => Display::Flex,
        "grid" | "inline-grid" => Display::Grid,
        "table" => Display::Table,
        "table-row" => Display::TableRow,
        "table-cell" => Display::TableCell,
        _ => fallback,
    }
}

fn parse_position(value: &str, fallback: Position) -> Position {
    match value {
        "static" => Position::Static,
        "relative" => Position::Relative,
        "absolute" => Position::Absolute,
        "fixed" => Position::Fixed,
        "sticky" => Position::Sticky,
        _ => fallback,
    }
}

fn parse_cursor(value: &str) -> Option<Cursor> {
    let keyword = value.split(',').next_back()?.trim();
    match keyword {
        "auto" => Some(Cursor::Auto),
        "default" => Some(Cursor::Default),
        "none" => Some(Cursor::None),
        "context-menu" => Some(Cursor::ContextMenu),
        "help" => Some(Cursor::Help),
        "pointer" => Some(Cursor::Pointer),
        "progress" => Some(Cursor::Progress),
        "wait" => Some(Cursor::Wait),
        "cell" => Some(Cursor::Cell),
        "crosshair" => Some(Cursor::Crosshair),
        "text" => Some(Cursor::Text),
        "vertical-text" => Some(Cursor::VerticalText),
        "alias" => Some(Cursor::Alias),
        "copy" => Some(Cursor::Copy),
        "move" => Some(Cursor::Move),
        "no-drop" => Some(Cursor::NoDrop),
        "not-allowed" => Some(Cursor::NotAllowed),
        "grab" => Some(Cursor::Grab),
        "grabbing" => Some(Cursor::Grabbing),
        "all-scroll" => Some(Cursor::AllScroll),
        "col-resize" => Some(Cursor::ColResize),
        "row-resize" => Some(Cursor::RowResize),
        "n-resize" => Some(Cursor::NResize),
        "e-resize" => Some(Cursor::EResize),
        "s-resize" => Some(Cursor::SResize),
        "w-resize" => Some(Cursor::WResize),
        "ne-resize" => Some(Cursor::NeResize),
        "nw-resize" => Some(Cursor::NwResize),
        "se-resize" => Some(Cursor::SeResize),
        "sw-resize" => Some(Cursor::SwResize),
        "ew-resize" => Some(Cursor::EwResize),
        "ns-resize" => Some(Cursor::NsResize),
        "nesw-resize" => Some(Cursor::NeswResize),
        "nwse-resize" => Some(Cursor::NwseResize),
        "zoom-in" => Some(Cursor::ZoomIn),
        "zoom-out" => Some(Cursor::ZoomOut),
        _ => None,
    }
}

pub(super) fn parse_length(value: &str) -> Length {
    let trimmed = value.trim();
    if trimmed == "auto" {
        return Length::Auto;
    }
    if let Some(math_len) = parse_math_length(trimmed) {
        return math_len;
    }
    if let Some(pct) = trimmed.strip_suffix('%')
        && let Ok(n) = pct.trim().parse::<f32>()
        && n.is_finite()
    {
        return Length::Percent(n);
    }
    if let Some(px) = trimmed.strip_suffix("px")
        && let Ok(n) = px.trim().parse::<f32>()
        && n.is_finite()
    {
        return Length::Px(n);
    }
    if let Some(em) = trimmed
        .strip_suffix("rem")
        .or_else(|| trimmed.strip_suffix("em"))
        && let Ok(n) = em.trim().parse::<f32>()
        && n.is_finite()
    {
        let scaled = n * 16.0;
        return if scaled.is_finite() {
            Length::Px(scaled)
        } else {
            Length::Auto
        };
    }
    if let Some(vp_len) = parse_viewport_length(trimmed) {
        return vp_len;
    }
    if let Ok(n) = trimmed.parse::<f32>()
        && n.is_finite()
    {
        return Length::Px(n);
    }
    Length::Auto
}

pub(super) fn clamp_non_negative_length(len: Length) -> Length {
    match len {
        Length::Auto => Length::Auto,
        Length::Px(n) => Length::Px(n.max(0.0)),
        Length::Percent(n) => Length::Percent(n.max(0.0)),
        Length::Vw(n) => Length::Vw(n.max(0.0)),
        Length::Vh(n) => Length::Vh(n.max(0.0)),
        Length::Vmin(n) => Length::Vmin(n.max(0.0)),
        Length::Vmax(n) => Length::Vmax(n.max(0.0)),
        Length::Calc { px, pct } => Length::Calc { px, pct },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_url_shorthand_resets_prior_background_color() {
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_declaration(&mut style, &mut flags, "background-color", "crimson");
        assert!(style.background.is_some());
        apply_declaration(
            &mut style,
            &mut flags,
            "background",
            "url('/hero.png') no-repeat",
        );
        assert_eq!(style.background, None);
        assert_eq!(style.background_gradient, None);
    }

    #[test]
    fn currentcolor_resolves_for_background_and_border() {
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_declaration(&mut style, &mut flags, "color", "steelblue");
        apply_declaration(&mut style, &mut flags, "background-color", "currentcolor");
        apply_declaration(&mut style, &mut flags, "border", "1px solid currentcolor");
        assert_eq!(style.background, style.color);
        assert_eq!(style.border_color, style.color);
    }
}
