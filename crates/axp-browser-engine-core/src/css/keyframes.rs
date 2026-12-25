//! CSS `@keyframes` rule parsing, `animation` shorthand/longhand parsing, and forwards-fill evaluation.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;

use cssparser::{ParseError, Parser, Token};

use crate::dom::SlabDom;

use super::at_rules::{MediaEnv, media_query_matches};
use super::at_rules_ext::eval_supports_query;
use super::custom_props::{CustomPropScope, resolve_var_references};
use super::flex_grid::split_top_level_whitespace;
use super::parser::{apply_declaration, parse_declaration_list};
use super::rule_index::media_env_key;
use super::single_style::collect_style_texts_fast;
use super::style_map::FxHashMap;
use super::types::{ComputedStyle, Declaration, InheritedFlags};

const MAX_KEYFRAME_DEPTH: usize = 16;
const MAX_CACHED_KEYFRAME_SHEETS: usize = 128;

/// CSS `animation-fill-mode` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AnimationFillMode {
    /// No animation styles are applied before or after execution.
    #[default]
    None,
    /// Retain computed values from the final keyframe after the animation completes.
    Forwards,
    /// Apply the initial keyframe values during the delay period.
    Backwards,
    /// Apply both `backwards` and `forwards` fill behavior.
    Both,
}

/// Subset of CSS `animation-*` properties needed for forwards-fill keyframe evaluation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimationSpec {
    /// Case-sensitive `@keyframes` name, or `None` for `animation-name: none`.
    pub name: Option<String>,
    /// Animation duration in milliseconds.
    pub duration_ms: f32,
    /// Animation delay in milliseconds (may be negative).
    pub delay_ms: f32,
    /// Fill mode controlling whether the final keyframe persists after completion.
    pub fill_mode: AnimationFillMode,
}

impl AnimationSpec {
    /// Return the total delay + duration in milliseconds, clamped non-negative.
    #[must_use]
    pub fn total_ms(&self) -> f32 {
        (self.delay_ms + self.duration_ms).max(0.0)
    }

    /// Return `true` when this animation retains its final keyframe after finishing.
    #[must_use]
    pub fn fills_forwards(&self) -> bool {
        matches!(
            self.fill_mode,
            AnimationFillMode::Forwards | AnimationFillMode::Both
        )
    }
}

/// Single stop within a `@keyframes` rule (`from`/`0%` .. `to`/`100%`).
#[derive(Debug, Clone)]
pub(super) struct KeyframeStop {
    pub(super) offset: f32,
    pub(super) declarations: Vec<Declaration>,
}

/// Case-sensitive map from `@keyframes` name to ordered stops.
pub(super) type KeyframeMap = FxHashMap<String, Vec<KeyframeStop>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct KeyframeCacheKey {
    content_hash: u64,
    text_len: usize,
    media_env_key: u64,
}

struct KeyframeCache {
    entries: FxHashMap<KeyframeCacheKey, Arc<KeyframeMap>>,
    order: VecDeque<KeyframeCacheKey>,
}

impl KeyframeCache {
    fn new() -> Self {
        Self {
            entries: FxHashMap::default(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, key: &KeyframeCacheKey) -> Option<Arc<KeyframeMap>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: KeyframeCacheKey, map: Arc<KeyframeMap>) {
        if self.entries.contains_key(&key) {
            return;
        }
        while self.order.len() >= MAX_CACHED_KEYFRAME_SHEETS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key);
        self.entries.insert(key, map);
    }
}

thread_local! {
    static KEYFRAME_CACHE: RefCell<KeyframeCache> = RefCell::new(KeyframeCache::new());
    static ANIMATION_ELAPSED_MS: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Set the elapsed animation clock in milliseconds for forwards-fill evaluation.
///
/// Passing `None` evaluates `forwards`/`both` animations in their settled final state.
#[cfg(test)]
pub fn set_animation_elapsed_ms(elapsed_ms: Option<f64>) {
    ANIMATION_ELAPSED_MS.with(|cell| cell.set(elapsed_ms));
}

/// Return the currently configured animation elapsed time, if any.
#[must_use]
pub fn animation_elapsed_ms() -> Option<f64> {
    ANIMATION_ELAPSED_MS.with(Cell::get)
}

/// Collect all `@keyframes` rules from connected `<style>` sheets and `extra_css`.
pub(super) fn collect_keyframes_for_dom(
    dom: &SlabDom,
    env: &MediaEnv,
    extra_css: &[&str],
) -> KeyframeMap {
    let style_texts = collect_style_texts_fast(dom);
    let any_keyframes = style_texts
        .iter()
        .map(String::as_str)
        .chain(extra_css.iter().copied())
        .any(contains_keyframes_ascii);
    if !any_keyframes {
        return KeyframeMap::default();
    }

    let env_key = media_env_key(env);
    let mut combined = KeyframeMap::default();
    for css in style_texts
        .iter()
        .map(String::as_str)
        .chain(extra_css.iter().copied())
    {
        if !contains_keyframes_ascii(css) {
            continue;
        }
        let parsed = parse_keyframes_cached(css, env, env_key);
        for (name, stops) in parsed.iter() {
            combined.insert(name.clone(), stops.clone());
        }
    }
    combined
}

/// Parse `@keyframes` definitions from a single stylesheet string against `env`.
#[cfg(test)]
pub(super) fn parse_keyframes_from_stylesheet(css: &str, env: &MediaEnv) -> KeyframeMap {
    let mut out = KeyframeMap::default();
    parse_keyframes_inner(css, env, 0, &mut out);
    out
}

fn contains_keyframes_ascii(css: &str) -> bool {
    let needle = b"keyframes";
    css.as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn parse_keyframes_cached(css: &str, env: &MediaEnv, env_key: u64) -> Arc<KeyframeMap> {
    let key = KeyframeCacheKey {
        content_hash: fnv1a_hash(css.as_bytes()),
        text_len: css.len(),
        media_env_key: env_key,
    };
    if let Some(hit) = KEYFRAME_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }
    let mut out = KeyframeMap::default();
    parse_keyframes_inner(css, env, 0, &mut out);
    let arc = Arc::new(out);
    KEYFRAME_CACHE.with(|cache| cache.borrow_mut().insert(key, Arc::clone(&arc)));
    arc
}

fn parse_keyframes_inner(css: &str, env: &MediaEnv, depth: usize, out: &mut KeyframeMap) {
    if depth > MAX_KEYFRAME_DEPTH {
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
        if !found_block {
            continue;
        }
        let raw_prelude = parser.slice_from(prelude_start);
        let prelude = raw_prelude.trim_end_matches(['{', ';']).trim();
        let block_text = parser
            .parse_nested_block(|nested| {
                let block_start = nested.position();
                while nested.next().is_ok() {}
                Ok::<_, ParseError<()>>(nested.slice_from(block_start).to_owned())
            })
            .unwrap_or_default();

        let Some(kw) = at_keyword.as_deref() else {
            continue;
        };
        match kw {
            "keyframes" | "-webkit-keyframes" => {
                let name = strip_at_prefix(prelude, kw);
                if !name.is_empty() {
                    let unquoted = unquote_ident(name);
                    let stops = parse_keyframe_block(&block_text);
                    if !stops.is_empty() {
                        out.insert(unquoted.to_owned(), stops);
                    }
                }
            }
            "media" => {
                let query = strip_at_prefix(prelude, "media");
                if media_query_matches(query, env) {
                    parse_keyframes_inner(&block_text, env, depth.saturating_add(1), out);
                }
            }
            "supports" => {
                let query = strip_at_prefix(prelude, "supports");
                if eval_supports_query(query) {
                    parse_keyframes_inner(&block_text, env, depth.saturating_add(1), out);
                }
            }
            "layer" => {
                parse_keyframes_inner(&block_text, env, depth.saturating_add(1), out);
            }
            _ => {}
        }
    }
}

fn strip_at_prefix<'a>(prelude: &'a str, kw: &str) -> &'a str {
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

fn unquote_ident(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

fn parse_keyframe_block(block: &str) -> Vec<KeyframeStop> {
    let mut parser = Parser::new(block);
    let mut stops = Vec::new();
    while !parser.is_exhausted() {
        parser.skip_whitespace();
        if parser.is_exhausted() {
            break;
        }
        let sel_start = parser.position();
        let mut found_block = false;
        loop {
            match parser.next() {
                Ok(Token::CurlyBracketBlock) => {
                    found_block = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if !found_block {
            break;
        }
        let raw_sel = parser.slice_from(sel_start);
        let sel_str = raw_sel.trim_end_matches('{').trim();
        let body = parser
            .parse_nested_block(|nested| {
                let start = nested.position();
                while nested.next().is_ok() {}
                Ok::<_, ParseError<()>>(nested.slice_from(start).to_owned())
            })
            .unwrap_or_default();
        let decls = parse_declaration_list(&body);
        if decls.is_empty() {
            continue;
        }
        for part in sel_str.split(',') {
            if let Some(offset) = parse_keyframe_offset(part) {
                stops.push(KeyframeStop {
                    offset,
                    declarations: decls.clone(),
                });
            }
        }
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    stops
}

fn parse_keyframe_offset(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("from") {
        return Some(0.0);
    }
    if trimmed.eq_ignore_ascii_case("to") {
        return Some(1.0);
    }
    let pct = trimmed.strip_suffix('%')?;
    let num = pct.trim().parse::<f32>().ok()?;
    num.is_finite().then_some((num / 100.0).clamp(0.0, 1.0))
}

/// Apply an `animation` shorthand or longhand declaration while preserving `animation-name` case.
pub(super) fn apply_animation_declaration(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
) -> bool {
    match property {
        "animation" => {
            let spec = parse_animation_shorthand(raw_value);
            style.animation = spec.map(Box::new);
            true
        }
        "animation-name" => {
            let name = parse_animation_name(raw_value);
            let spec = style.animation.get_or_insert_with(Default::default);
            spec.name = name;
            true
        }
        "animation-duration" => {
            if let Some(ms) = parse_time_ms(raw_value.split(',').next().unwrap_or(raw_value)) {
                let spec = style.animation.get_or_insert_with(Default::default);
                spec.duration_ms = ms.max(0.0);
            }
            true
        }
        "animation-delay" => {
            if let Some(ms) = parse_time_ms(raw_value.split(',').next().unwrap_or(raw_value)) {
                let spec = style.animation.get_or_insert_with(Default::default);
                spec.delay_ms = ms;
            }
            true
        }
        "animation-fill-mode" => {
            if let Some(mode) =
                parse_fill_mode(raw_value.split(',').next().unwrap_or(raw_value).trim())
            {
                let spec = style.animation.get_or_insert_with(Default::default);
                spec.fill_mode = mode;
            }
            true
        }
        _ => false,
    }
}

fn parse_animation_name(raw: &str) -> Option<String> {
    let first = raw.split(',').next()?.trim();
    if first.is_empty() || first.eq_ignore_ascii_case("none") {
        return None;
    }
    let unquoted = unquote_ident(first);
    (!unquoted.is_empty() && !unquoted.eq_ignore_ascii_case("none")).then(|| unquoted.to_owned())
}

fn parse_animation_shorthand(raw: &str) -> Option<AnimationSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let first_item = split_top_level_commas(trimmed).into_iter().next()?;
    let tokens = split_top_level_whitespace(first_item.trim());
    let mut spec = AnimationSpec::default();
    let mut time_count = 0u8;

    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            if time_count == 0 {
                spec.duration_ms = ms.max(0.0);
            } else if time_count == 1 {
                spec.delay_ms = ms;
            }
            time_count = time_count.saturating_add(1);
            continue;
        }
        if let Some(mode) = parse_fill_mode(&lower) {
            spec.fill_mode = mode;
            continue;
        }
        if is_animation_keyword_or_fn(&lower) {
            continue;
        }
        if spec.name.is_none() {
            let unquoted = unquote_ident(token);
            if !unquoted.is_empty() {
                spec.name = Some(unquoted.to_owned());
            }
        }
    }
    (spec.name.is_some() || spec.fill_mode != AnimationFillMode::None).then_some(spec)
}

fn parse_fill_mode(value: &str) -> Option<AnimationFillMode> {
    if value.eq_ignore_ascii_case("forwards") {
        Some(AnimationFillMode::Forwards)
    } else if value.eq_ignore_ascii_case("backwards") {
        Some(AnimationFillMode::Backwards)
    } else if value.eq_ignore_ascii_case("both") {
        Some(AnimationFillMode::Both)
    } else if value.eq_ignore_ascii_case("none") {
        Some(AnimationFillMode::None)
    } else {
        None
    }
}

fn parse_time_ms(value: &str) -> Option<f32> {
    let trimmed = value.trim();
    if let Some(ms) = trimmed
        .strip_suffix("ms")
        .or_else(|| trimmed.strip_suffix("MS"))
    {
        let num = ms.trim().parse::<f32>().ok()?;
        return num.is_finite().then_some(num);
    }
    if let Some(secs) = trimmed
        .strip_suffix('s')
        .or_else(|| trimmed.strip_suffix('S'))
    {
        let num = secs.trim().parse::<f32>().ok()?;
        let ms = num * 1000.0;
        return ms.is_finite().then_some(ms);
    }
    None
}

fn is_animation_keyword_or_fn(lower: &str) -> bool {
    if lower.starts_with("cubic-bezier(")
        || lower.starts_with("steps(")
        || lower.starts_with("linear(")
    {
        return true;
    }
    if matches!(
        lower,
        "linear"
            | "ease"
            | "ease-in"
            | "ease-out"
            | "ease-in-out"
            | "step-start"
            | "step-end"
            | "infinite"
            | "normal"
            | "reverse"
            | "alternate"
            | "alternate-reverse"
            | "running"
            | "paused"
            | "auto"
    ) {
        return true;
    }
    lower.parse::<f32>().is_ok()
}

fn split_top_level_commas(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&src[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    parts
}

/// Apply the final (`100%`/`to`) keyframe declarations for completed `forwards`/`both` animations.
pub(super) fn apply_forwards_keyframes(
    style: &mut ComputedStyle,
    keyframes: &KeyframeMap,
    props: Option<&CustomPropScope>,
    elapsed_ms: Option<f64>,
) {
    if keyframes.is_empty() {
        return;
    }
    let Some(spec) = style.animation.as_deref() else {
        return;
    };
    if !spec.fills_forwards() {
        return;
    }
    let Some(name) = spec.name.as_deref() else {
        return;
    };
    let finished = match elapsed_ms {
        Some(ms) => ms >= f64::from(spec.total_ms()),
        None => true,
    };
    if !finished {
        return;
    }
    let Some(stops) = keyframes.get(name) else {
        return;
    };
    let mut flags = InheritedFlags::default();
    for stop in stops {
        if stop.offset >= 1.0 - f32::EPSILON {
            for decl in &stop.declarations {
                if decl.property.starts_with("--") {
                    continue;
                }
                if decl.has_var {
                    if let Some(resolved) = resolve_var_references(&decl.value, props) {
                        apply_declaration(style, &mut flags, &decl.property, &resolved);
                    }
                } else {
                    apply_declaration(style, &mut flags, &decl.property, &decl.value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::types::Visibility;

    #[test]
    fn parses_angular_fade_in_keyframes_and_shorthand() {
        let css = r#"
            @keyframes _ngcontent-abc_fadeIn {
                100% {
                    opacity: 100%;
                    visibility: visible;
                }
            }
        "#;
        let map = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let stops = map.get("_ngcontent-abc_fadeIn").expect("keyframes entry");
        assert_eq!(stops.len(), 1);
        assert!((stops[0].offset - 1.0).abs() <= f32::EPSILON);

        let mut style = ComputedStyle {
            opacity: 0.0,
            visibility: Visibility::Hidden,
            ..ComputedStyle::default()
        };
        assert!(apply_animation_declaration(
            &mut style,
            "animation",
            "1s linear forwards 0.5s _ngcontent-abc_fadeIn"
        ));
        let spec = style.animation.as_deref().expect("animation spec");
        assert_eq!(spec.name.as_deref(), Some("_ngcontent-abc_fadeIn"));
        assert!((spec.duration_ms - 1000.0).abs() <= f32::EPSILON);
        assert!((spec.delay_ms - 500.0).abs() <= f32::EPSILON);
        assert_eq!(spec.fill_mode, AnimationFillMode::Forwards);

        // Before completion (1000ms < 1500ms), final frame is not applied.
        apply_forwards_keyframes(&mut style, &map, None, Some(1000.0));
        assert_eq!(style.visibility, Visibility::Hidden);
        assert!((style.opacity - 0.0).abs() <= f32::EPSILON);

        // At completion (1500ms >= 1500ms), final frame is applied.
        apply_forwards_keyframes(&mut style, &map, None, Some(1500.0));
        assert_eq!(style.visibility, Visibility::Visible);
        assert!((style.opacity - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn parses_from_to_and_percentage_stops() {
        let css = r#"
            @keyframes fade {
                from { opacity: 0; }
                50% { opacity: 0.5; }
                to { opacity: 1; visibility: visible; }
            }
        "#;
        let map = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let stops = map.get("fade").expect("fade keyframes");
        assert_eq!(stops.len(), 3);
        assert!((stops[0].offset - 0.0).abs() <= f32::EPSILON);
        assert!((stops[1].offset - 0.5).abs() <= f32::EPSILON);
        assert!((stops[2].offset - 1.0).abs() <= f32::EPSILON);
    }
}
