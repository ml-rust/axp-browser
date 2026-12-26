//! Flex, CSS Grid, and min/max box-constraint declaration parsing.

use super::parser::{clamp_non_negative_length, parse_length, parse_px};
use super::types::{
    AlignItems, ComputedStyle, FlexDirection, FlexWrap, GridLine, GridPlacement, GridTrack,
    GridTrackBound, GridTracks, JustifyContent, Length, MAX_GRID_TRACKS,
};

pub(super) fn apply_flex_grid_declaration(style: &mut ComputedStyle, property: &str, v: &str) {
    match property {
        "min-width" => style.min_width = clamp_non_negative_length(parse_length(v)),
        "max-width" => style.max_width = parse_max_length(v),
        "min-height" => style.min_height = clamp_non_negative_length(parse_length(v)),
        "max-height" => style.max_height = parse_max_length(v),
        "grid-column" => style.grid_column = parse_grid_placement(v),
        "grid-row" => style.grid_row = parse_grid_placement(v),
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
        "flex-basis" => style.flex_basis = parse_flex_basis(v),
        "flex" => apply_flex_shorthand(style, v),
        "gap" => apply_gap_shorthand(style, v),
        "row-gap" => style.row_gap = parse_px(v).max(0.0),
        "column-gap" => style.column_gap = parse_px(v).max(0.0),
        "grid-template-columns" => apply_grid_template(style, v, true),
        "grid-template-rows" => apply_grid_template(style, v, false),
        "container-type" => {
            style.container_type = if v == "normal" || v == "none" {
                None
            } else {
                Some(v.to_owned())
            };
        }
        "container-name" => {
            style.container_name = if v == "none" {
                None
            } else {
                Some(v.to_owned())
            };
        }
        "container" => {
            if let Some((name, ctype)) = v.split_once('/') {
                let n = name.trim();
                let t = ctype.trim();
                style.container_name = (!n.is_empty() && n != "none").then(|| n.to_owned());
                style.container_type =
                    (!t.is_empty() && t != "normal" && t != "none").then(|| t.to_owned());
            } else if !v.is_empty() && v != "none" {
                style.container_name = Some(v.to_owned());
            }
        }
        _ => {}
    }
}

fn parse_max_length(value: &str) -> Length {
    if value.trim() == "none" {
        return Length::Auto;
    }
    clamp_non_negative_length(parse_length(value))
}

fn parse_grid_placement(value: &str) -> GridPlacement {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "auto" {
        return GridPlacement::default();
    }
    if let Some((start_str, end_str)) = trimmed.split_once('/') {
        return GridPlacement {
            start: parse_grid_line(start_str),
            end: parse_grid_line(end_str),
        };
    }
    GridPlacement {
        start: parse_grid_line(trimmed),
        end: GridLine::Auto,
    }
}

fn parse_grid_line(token: &str) -> GridLine {
    let t = token.trim();
    if t.is_empty() || t == "auto" {
        return GridLine::Auto;
    }
    if let Some(rest) = t.strip_prefix("span") {
        let count_str = rest.trim();
        if let Ok(n) = count_str.parse::<u16>()
            && n > 0
        {
            return GridLine::Span(n);
        }
        return GridLine::Auto;
    }
    if let Ok(line) = t.parse::<i16>()
        && line != 0
    {
        return GridLine::Line(line);
    }
    GridLine::Auto
}

fn apply_grid_template(style: &mut ComputedStyle, value: &str, is_columns: bool) {
    let tracks = parse_grid_template(value);
    if tracks.is_empty() {
        if let Some(gt) = style.grid_tracks.as_deref_mut() {
            if is_columns {
                gt.columns.clear();
            } else {
                gt.rows.clear();
            }
        }
    } else {
        let gt = style
            .grid_tracks
            .get_or_insert_with(|| Box::new(GridTracks::default()));
        if is_columns {
            gt.columns = tracks;
        } else {
            gt.rows = tracks;
        }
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

fn parse_flex_basis(value: &str) -> Length {
    let trimmed = value.trim();
    if trimmed == "auto" || trimmed == "content" {
        return Length::Auto;
    }
    clamp_non_negative_length(parse_length(trimmed))
}

fn parse_flex_factor(token: &str) -> Option<f32> {
    let n = token.trim().parse::<f32>().ok()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn apply_flex_shorthand(style: &mut ComputedStyle, value: &str) {
    let trimmed = value.trim();
    match trimmed {
        "none" => {
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.flex_basis = Length::Auto;
            return;
        }
        "auto" => {
            style.flex_grow = 1.0;
            style.flex_shrink = 1.0;
            style.flex_basis = Length::Auto;
            return;
        }
        "initial" => {
            style.flex_grow = 0.0;
            style.flex_shrink = 1.0;
            style.flex_basis = Length::Auto;
            return;
        }
        _ => {}
    }
    let parts = split_top_level_whitespace(trimmed);
    match parts.as_slice() {
        [single] => {
            if let Some(grow) = parse_flex_factor(single) {
                style.flex_grow = grow;
                style.flex_shrink = 1.0;
                style.flex_basis = Length::Px(0.0);
            } else {
                style.flex_grow = 1.0;
                style.flex_shrink = 1.0;
                style.flex_basis = parse_flex_basis(single);
            }
        }
        [first, second] => {
            let Some(grow) = parse_flex_factor(first) else {
                return;
            };
            style.flex_grow = grow;
            if let Some(shrink) = parse_flex_factor(second) {
                style.flex_shrink = shrink;
                style.flex_basis = Length::Px(0.0);
            } else {
                style.flex_shrink = 1.0;
                style.flex_basis = parse_flex_basis(second);
            }
        }
        [first, second, third, ..] => {
            let Some(grow) = parse_flex_factor(first) else {
                return;
            };
            let Some(shrink) = parse_flex_factor(second) else {
                return;
            };
            style.flex_grow = grow;
            style.flex_shrink = shrink;
            style.flex_basis = parse_flex_basis(third);
        }
        [] => {}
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

pub(super) fn split_top_level_whitespace(src: &str) -> Vec<&str> {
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
    let pattern: Vec<GridTrack> = split_top_level_whitespace(pattern_str)
        .into_iter()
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
    if let Some(inner) = t.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
        let args = super::values::split_top_level_commas(inner);
        if args.len() != 2 {
            return None;
        }
        let min = parse_grid_track_bound(args[0], false)?;
        let max = parse_grid_track_bound(args[1], true)?;
        return Some(GridTrack::MinMax { min, max });
    }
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

fn parse_grid_track_bound(token: &str, allow_fr: bool) -> Option<GridTrackBound> {
    let t = token.trim();
    if t == "auto" || t == "min-content" || t == "max-content" {
        return Some(GridTrackBound::Auto);
    }
    if let Some(fr) = t.strip_suffix("fr") {
        if !allow_fr {
            return None;
        }
        let n = fr.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(GridTrackBound::Fr(n.max(0.0)));
    }
    match parse_length(t) {
        Length::Px(px) if px.is_finite() => Some(GridTrackBound::Px(px.max(0.0))),
        Length::Percent(pct) if pct.is_finite() => Some(GridTrackBound::Percent(pct.max(0.0))),
        Length::Auto => Some(GridTrackBound::Auto),
        _ => None,
    }
}
