//! CSS rule, selector, declaration, and value parsing backed by `cssparser`.

use cssparser::{ParseError, Parser, Token};

use super::at_rules::{LayerRegistry, MediaEnv, join_layer_name, media_query_matches};
use super::selector::parse_selector_list;
use super::types::{
    AlignItems, BoxEdges, Color, ComputedStyle, Declaration, Display, FlexDirection, FlexWrap,
    GridTrack, GridTracks, InheritedFlags, JustifyContent, Length, MAX_GRID_TRACKS, Position,
    StyleRule, Visibility,
};

const MAX_AT_RULE_DEPTH: usize = 16;

pub(super) fn parse_stylesheet(
    css: &str,
    env: &MediaEnv,
    layers: &mut LayerRegistry,
    out: &mut Vec<StyleRule>,
    next_order: &mut usize,
) {
    parse_stylesheet_inner(css, env, layers, None, None, 0, out, next_order);
}

#[allow(clippy::too_many_arguments)]
fn parse_stylesheet_inner(
    css: &str,
    env: &MediaEnv,
    layers: &mut LayerRegistry,
    layer_prefix: Option<&str>,
    layer_rank: Option<usize>,
    depth: usize,
    out: &mut Vec<StyleRule>,
    next_order: &mut usize,
) {
    if depth > MAX_AT_RULE_DEPTH {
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
                Ok(Token::Semicolon) => {
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        let raw_prelude = parser.slice_from(prelude_start);
        let prelude = raw_prelude.trim_end_matches(['{', ';']).trim();

        if !found_block {
            if let Some(kw) = at_keyword.as_deref()
                && kw == "layer"
            {
                let rest = strip_at_keyword(prelude, "layer");
                layers.register_list(rest, layer_prefix);
            }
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
            handle_at_rule_block(
                kw,
                prelude,
                &block_text,
                env,
                layers,
                layer_prefix,
                layer_rank,
                depth,
                out,
                next_order,
            );
            continue;
        }

        let decls = parse_declaration_list(&block_text);
        if decls.is_empty() {
            continue;
        }
        let selector_list = parse_selector_list(prelude);
        for selector in selector_list.selectors {
            out.push(StyleRule {
                selector,
                declarations: decls.clone(),
                layer_rank,
                order: *next_order,
            });
            *next_order = next_order.saturating_add(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_at_rule_block(
    kw: &str,
    prelude: &str,
    block_text: &str,
    env: &MediaEnv,
    layers: &mut LayerRegistry,
    layer_prefix: Option<&str>,
    layer_rank: Option<usize>,
    depth: usize,
    out: &mut Vec<StyleRule>,
    next_order: &mut usize,
) {
    match kw {
        "media" => {
            let query = strip_at_keyword(prelude, "media");
            if media_query_matches(query, env) {
                parse_stylesheet_inner(
                    block_text,
                    env,
                    layers,
                    layer_prefix,
                    layer_rank,
                    depth.saturating_add(1),
                    out,
                    next_order,
                );
            }
        }
        "layer" => {
            let name = strip_at_keyword(prelude, "layer").trim();
            let (next_prefix, next_rank) = if name.is_empty() {
                (None, layers.register_anon())
            } else {
                let full = join_layer_name(layer_prefix, name);
                let rank = layers.register_named(&full);
                (Some(full), rank)
            };
            parse_stylesheet_inner(
                block_text,
                env,
                layers,
                next_prefix.as_deref(),
                Some(next_rank),
                depth.saturating_add(1),
                out,
                next_order,
            );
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
    let mut parser = Parser::new(css);
    let mut decls = Vec::new();

    while !parser.is_exhausted() {
        parser.skip_whitespace();
        let Ok(Token::Ident(name)) = parser.next() else {
            consume_until_semicolon(&mut parser);
            continue;
        };
        let property = if name.starts_with("--") {
            name.to_string()
        } else {
            name.to_ascii_lowercase()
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
            decls.push(Declaration {
                property,
                value: cleaned.to_owned(),
                important,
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
    let v = value.trim().to_ascii_lowercase();
    match property {
        "display" => style.display = parse_display(&v, style.display),
        "visibility" => {
            style.visibility = match v.as_str() {
                "hidden" | "collapse" => Visibility::Hidden,
                _ => Visibility::Visible,
            };
            flags.visibility_set = true;
        }
        "opacity" => {
            if let Ok(num) = v.parse::<f32>()
                && num.is_finite()
            {
                style.opacity = num.clamp(0.0, 1.0);
            }
        }
        "position" => style.position = parse_position(&v, style.position),
        "z-index" => {
            style.z_index = if v == "auto" {
                None
            } else {
                v.parse::<i32>().ok()
            }
        }
        "pointer-events" => {
            style.pointer_events_none = v == "none";
            flags.pointer_events_set = true;
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            style.overflow_hidden = v.contains("hidden") || v.contains("clip");
        }
        "width" => style.width = clamp_non_negative_length(parse_length(&v)),
        "height" => style.height = clamp_non_negative_length(parse_length(&v)),
        "top" => style.top = parse_length(&v),
        "left" => style.left = parse_length(&v),
        "margin" => style.margin = parse_box_edges(&v),
        "margin-top" => style.margin.top = parse_px(&v),
        "margin-right" => style.margin.right = parse_px(&v),
        "margin-bottom" => style.margin.bottom = parse_px(&v),
        "margin-left" => style.margin.left = parse_px(&v),
        "padding" => style.padding = clamp_non_negative_edges(parse_box_edges(&v)),
        "padding-top" => style.padding.top = parse_px(&v).max(0.0),
        "padding-right" => style.padding.right = parse_px(&v).max(0.0),
        "padding-bottom" => style.padding.bottom = parse_px(&v).max(0.0),
        "padding-left" => style.padding.left = parse_px(&v).max(0.0),
        "background" | "background-color" => style.background = parse_color(&v),
        "color" => {
            style.color = parse_color(&v);
            flags.color_set = true;
        }
        "border-color" => style.border_color = parse_color(&v),
        "border-width" => style.border_width = parse_px(&v).max(0.0),
        "border-radius" => style.border_radius = parse_px(&v).max(0.0),
        "border" => apply_border_shorthand(style, &v),
        "font-size" => {
            let px = parse_px(&v);
            if px > 0.0 {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "-webkit-text-security" => {
            style.webkit_text_security = v != "none";
            flags.text_security_set = true;
        }
        "isolation" => style.isolation_isolate = v == "isolate",
        "transform" => style.has_transform = v != "none",
        "filter" => style.has_filter = v != "none",
        "clip-path" => style.has_clip_path = v != "none",
        "contain" => {
            style.contain_paint =
                v.contains("paint") || v.contains("strict") || v.contains("content");
        }
        _ => apply_flex_grid_declaration(style, property, &v),
    }
}

fn apply_flex_grid_declaration(style: &mut ComputedStyle, property: &str, v: &str) {
    match property {
        "flex-direction" => style.flex_direction = parse_flex_direction(v, style.flex_direction),
        "flex-wrap" => style.flex_wrap = parse_flex_wrap(v, style.flex_wrap),
        "justify-content" => {
            style.justify_content = parse_justify_content(v, style.justify_content);
        }
        "align-items" => style.align_items = parse_align_items(v, style.align_items),
        "flex-grow" => {
            if let Ok(n) = v.parse::<f32>()
                && n.is_finite()
            {
                style.flex_grow = n.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Ok(n) = v.parse::<f32>()
                && n.is_finite()
            {
                style.flex_shrink = n.max(0.0);
            }
        }
        "gap" => apply_gap_shorthand(style, v),
        "row-gap" => style.row_gap = parse_px(v).max(0.0),
        "column-gap" => style.column_gap = parse_px(v).max(0.0),
        "grid-template-columns" => {
            let tracks = parse_grid_template(v);
            if tracks.is_empty() {
                if let Some(gt) = style.grid_tracks.as_deref_mut() {
                    gt.columns.clear();
                }
            } else {
                style
                    .grid_tracks
                    .get_or_insert_with(|| Box::new(GridTracks::default()))
                    .columns = tracks;
            }
        }
        "grid-template-rows" => {
            let tracks = parse_grid_template(v);
            if tracks.is_empty() {
                if let Some(gt) = style.grid_tracks.as_deref_mut() {
                    gt.rows.clear();
                }
            } else {
                style
                    .grid_tracks
                    .get_or_insert_with(|| Box::new(GridTracks::default()))
                    .rows = tracks;
            }
        }
        _ => {}
    }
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

fn parse_flex_direction(value: &str, fallback: FlexDirection) -> FlexDirection {
    match value {
        "row" => FlexDirection::Row,
        "column" => FlexDirection::Column,
        "row-reverse" => FlexDirection::RowReverse,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => fallback,
    }
}

fn parse_flex_wrap(value: &str, fallback: FlexWrap) -> FlexWrap {
    match value {
        "nowrap" => FlexWrap::NoWrap,
        "wrap" | "wrap-reverse" => FlexWrap::Wrap,
        _ => fallback,
    }
}

fn parse_justify_content(value: &str, fallback: JustifyContent) -> JustifyContent {
    match value {
        "flex-start" | "start" | "left" => JustifyContent::FlexStart,
        "center" => JustifyContent::Center,
        "flex-end" | "end" | "right" => JustifyContent::FlexEnd,
        "space-between" => JustifyContent::SpaceBetween,
        "space-around" => JustifyContent::SpaceAround,
        "space-evenly" => JustifyContent::SpaceEvenly,
        _ => fallback,
    }
}

fn parse_align_items(value: &str, fallback: AlignItems) -> AlignItems {
    match value {
        "stretch" => AlignItems::Stretch,
        "flex-start" | "start" => AlignItems::FlexStart,
        "center" => AlignItems::Center,
        "flex-end" | "end" => AlignItems::FlexEnd,
        _ => fallback,
    }
}

fn apply_gap_shorthand(style: &mut ComputedStyle, value: &str) {
    let parts: Vec<f32> = value
        .split_ascii_whitespace()
        .map(|tok| parse_px(tok).max(0.0))
        .collect();
    match parts.as_slice() {
        [single] => {
            style.gap = *single;
            style.row_gap = *single;
            style.column_gap = *single;
        }
        [row, col, ..] => {
            style.gap = *row;
            style.row_gap = *row;
            style.column_gap = *col;
        }
        [] => {}
    }
}

fn parse_grid_template(value: &str) -> Vec<GridTrack> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "none" {
        return Vec::new();
    }
    let mut tracks = Vec::new();
    for token in split_top_level_whitespace(trimmed) {
        if tracks.len() >= MAX_GRID_TRACKS {
            break;
        }
        if let Some(inner) = token
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            append_repeated_tracks(inner, &mut tracks);
        } else if let Some(track) = parse_grid_track(token) {
            tracks.push(track);
        }
    }
    tracks
}

fn split_top_level_whitespace(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0usize;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                depth = depth.saturating_add(1);
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    parts.push(&src[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        parts.push(&src[s..]);
    }
    parts
}

fn append_repeated_tracks(inner: &str, tracks: &mut Vec<GridTrack>) {
    let Some((count_str, pattern_str)) = inner.split_once(',') else {
        return;
    };
    let Ok(count) = count_str.trim().parse::<usize>() else {
        return;
    };
    if count == 0 {
        return;
    }
    let pattern: Vec<GridTrack> = pattern_str
        .split_ascii_whitespace()
        .filter_map(parse_grid_track)
        .collect();
    if pattern.is_empty() {
        return;
    }
    for _ in 0..count.min(MAX_GRID_TRACKS) {
        for &track in &pattern {
            if tracks.len() >= MAX_GRID_TRACKS {
                return;
            }
            tracks.push(track);
        }
    }
}

fn parse_grid_track(token: &str) -> Option<GridTrack> {
    let t = token.trim();
    if t == "auto" {
        return Some(GridTrack::Auto);
    }
    if let Some(fr) = t.strip_suffix("fr") {
        let n = fr.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(GridTrack::Fr(n.max(0.0)));
    }
    match parse_length(t) {
        Length::Px(px) if px.is_finite() => Some(GridTrack::Px(px.max(0.0))),
        Length::Auto => Some(GridTrack::Auto),
        _ => None,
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

fn parse_length(value: &str) -> Length {
    let trimmed = value.trim();
    if trimmed == "auto" {
        return Length::Auto;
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
    if let Ok(n) = trimmed.parse::<f32>()
        && n.is_finite()
    {
        return Length::Px(n);
    }
    Length::Auto
}

fn clamp_non_negative_length(len: Length) -> Length {
    match len {
        Length::Auto => Length::Auto,
        Length::Px(n) => Length::Px(n.max(0.0)),
        Length::Percent(n) => Length::Percent(n.max(0.0)),
    }
}

fn clamp_non_negative_edges(edges: BoxEdges) -> BoxEdges {
    BoxEdges {
        top: edges.top.max(0.0),
        right: edges.right.max(0.0),
        bottom: edges.bottom.max(0.0),
        left: edges.left.max(0.0),
    }
}

fn parse_px(value: &str) -> f32 {
    match parse_length(value) {
        Length::Px(px) => px,
        _ => 0.0,
    }
}

fn parse_box_edges(value: &str) -> BoxEdges {
    let parts: Vec<f32> = value.split_ascii_whitespace().map(parse_px).collect();
    match parts.as_slice() {
        [a] => BoxEdges {
            top: *a,
            right: *a,
            bottom: *a,
            left: *a,
        },
        [v, h] => BoxEdges {
            top: *v,
            right: *h,
            bottom: *v,
            left: *h,
        },
        [t, h, b] => BoxEdges {
            top: *t,
            right: *h,
            bottom: *b,
            left: *h,
        },
        [t, r, b, l, ..] => BoxEdges {
            top: *t,
            right: *r,
            bottom: *b,
            left: *l,
        },
        [] => BoxEdges::default(),
    }
}

fn apply_border_shorthand(style: &mut ComputedStyle, value: &str) {
    if value == "none" {
        style.border_width = 0.0;
        style.border_color = None;
        return;
    }
    for token in split_top_level_whitespace(value) {
        if let Some(color) = parse_color(token) {
            style.border_color = Some(color);
        } else if token.ends_with("px") || token.chars().all(|c| c.is_ascii_digit() || c == '.') {
            style.border_width = parse_px(token).max(0.0);
        }
    }
}

fn parse_color(value: &str) -> Option<Color> {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = v
        .strip_prefix("rgba(")
        .or_else(|| v.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_rgb_color(inner);
    }
    parse_named_color(v)
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let bytes = hex.as_bytes();
    let nibble = |b: u8| -> Option<u8> {
        let ch = b as char;
        ch.to_digit(16).map(|d| d as u8)
    };
    let pair = |hi: u8, lo: u8| -> Option<u8> { Some((nibble(hi)? << 4) | nibble(lo)?) };
    match bytes {
        [r, g, b] => Some(Color {
            r: pair(*r, *r)?,
            g: pair(*g, *g)?,
            b: pair(*b, *b)?,
            a: 255,
        }),
        [r, g, b, a] => Some(Color {
            r: pair(*r, *r)?,
            g: pair(*g, *g)?,
            b: pair(*b, *b)?,
            a: pair(*a, *a)?,
        }),
        [r1, r2, g1, g2, b1, b2] => Some(Color {
            r: pair(*r1, *r2)?,
            g: pair(*g1, *g2)?,
            b: pair(*b1, *b2)?,
            a: 255,
        }),
        [r1, r2, g1, g2, b1, b2, a1, a2] => Some(Color {
            r: pair(*r1, *r2)?,
            g: pair(*g1, *g2)?,
            b: pair(*b1, *b2)?,
            a: pair(*a1, *a2)?,
        }),
        _ => None,
    }
}

fn parse_rgb_color(inner: &str) -> Option<Color> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let parse_chan = |idx: usize, max: f32| -> Option<f32> {
        let n = parts.get(idx)?.parse::<f32>().ok()?;
        n.is_finite().then_some(n.clamp(0.0, max))
    };
    let r = parse_chan(0, 255.0)? as u8;
    let g = parse_chan(1, 255.0)? as u8;
    let b = parse_chan(2, 255.0)? as u8;
    let a = if parts.len() > 3 {
        (parse_chan(3, 1.0)? * 255.0).round() as u8
    } else {
        255
    };
    Some(Color { r, g, b, a })
}

fn parse_named_color(name: &str) -> Option<Color> {
    let (r, g, b, a) = match name {
        "transparent" => (0, 0, 0, 0),
        "black" => (0, 0, 0, 255),
        "white" => (255, 255, 255, 255),
        "red" => (255, 0, 0, 255),
        "green" => (0, 128, 0, 255),
        "blue" => (0, 0, 255, 255),
        "gray" | "grey" => (128, 128, 128, 255),
        "silver" => (192, 192, 192, 255),
        "yellow" => (255, 255, 0, 255),
        "orange" => (255, 165, 0, 255),
        "purple" => (128, 0, 128, 255),
        "cyan" | "aqua" => (0, 255, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255, 255),
        "navy" => (0, 0, 128, 255),
        "teal" => (0, 128, 128, 255),
        "lime" => (0, 255, 0, 255),
        "maroon" => (128, 0, 0, 255),
        "olive" => (128, 128, 0, 255),
        _ => return None,
    };
    Some(Color { r, g, b, a })
}
