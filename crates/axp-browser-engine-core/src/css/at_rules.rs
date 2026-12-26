//! CSS `@media` query evaluation and `@layer` ordering registry.

/// Preferred user color scheme for `@media (prefers-color-scheme: ...)` queries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorScheme {
    /// Light appearance mode.
    #[default]
    Light,
    /// Dark appearance mode.
    Dark,
}

/// Viewport and user-preference environment used to evaluate `@media` queries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaEnv {
    /// Viewport width in CSS pixels.
    pub viewport_width: f32,
    /// Viewport height in CSS pixels.
    pub viewport_height: f32,
    /// Preferred color scheme.
    pub color_scheme: ColorScheme,
}

impl Default for MediaEnv {
    fn default() -> Self {
        Self {
            viewport_width: 1280.0,
            viewport_height: 720.0,
            color_scheme: ColorScheme::Light,
        }
    }
}

/// Tracks first-appearance CSS cascade layer order within a style calculation.
#[derive(Debug, Default)]
pub(crate) struct LayerRegistry {
    order: Vec<String>,
    anon_counter: usize,
}

impl LayerRegistry {
    /// Register a named layer if unseen and return its stable rank.
    pub(crate) fn register_named(&mut self, name: &str) -> usize {
        if let Some(pos) = self.order.iter().position(|existing| existing == name) {
            return pos;
        }
        let rank = self.order.len();
        self.order.push(name.to_owned());
        rank
    }

    /// Register a unique anonymous `@layer { ... }` block and return its rank.
    pub(crate) fn register_anon(&mut self) -> usize {
        let name = format!("\0anon-{}", self.anon_counter);
        self.anon_counter = self.anon_counter.saturating_add(1);
        let rank = self.order.len();
        self.order.push(name);
        rank
    }

    /// Register a comma-separated list of layer names from `@layer a, b;`.
    pub(crate) fn register_list(&mut self, prelude: &str, prefix: Option<&str>) {
        for raw in prelude.split(',') {
            let name = raw.trim();
            if name.is_empty() {
                continue;
            }
            let full = join_layer_name(prefix, name);
            let _ = self.register_named(&full);
        }
    }

    /// Consume the registry and return layer names in first-appearance order.
    pub(crate) fn into_names(self) -> Vec<String> {
        self.order
    }
}

/// Join an optional parent layer name with a child layer name using `.`.
pub(crate) fn join_layer_name(prefix: Option<&str>, name: &str) -> String {
    match prefix {
        Some(p) if !p.is_empty() => format!("{p}.{name}"),
        _ => name.to_owned(),
    }
}

/// Evaluate a comma-separated CSS `@media` query list against `env`.
pub(crate) fn media_query_matches(query: &str, env: &MediaEnv) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    split_top_level_commas(trimmed)
        .into_iter()
        .any(|branch| eval_media_branch(branch.trim(), env))
}

fn eval_media_branch(branch: &str, env: &MediaEnv) -> bool {
    if branch.is_empty() {
        return false;
    }
    let (negated, rest) = strip_leading_keyword(branch, "not");
    let (_, body) = strip_leading_keyword(rest, "only");
    let parts = split_top_level_and(body);
    let matched = !parts.is_empty() && parts.into_iter().all(|part| eval_media_atom(part, env));
    if negated { !matched } else { matched }
}

fn strip_leading_keyword<'a>(input: &'a str, kw: &str) -> (bool, &'a str) {
    let trimmed = input.trim_start();
    if trimmed.len() >= kw.len()
        && trimmed
            .get(..kw.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kw))
    {
        let after = &trimmed[kw.len()..];
        if after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace()) {
            return (true, after.trim_start());
        }
    }
    (false, trimmed)
}

fn eval_media_atom(atom: &str, env: &MediaEnv) -> bool {
    let t = atom.trim();
    if let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return eval_media_feature(inner.trim(), env);
    }
    match t.to_ascii_lowercase().as_str() {
        "all" | "screen" => true,
        "print" => false,
        _ => false,
    }
}

fn eval_media_feature(inner: &str, env: &MediaEnv) -> bool {
    if let Some((raw_name, raw_val)) = inner.split_once(':') {
        let name = raw_name.trim().to_ascii_lowercase();
        let val = raw_val.trim().to_ascii_lowercase();
        return match name.as_str() {
            "min-width" => parse_media_px(&val).is_some_and(|px| env.viewport_width >= px),
            "max-width" => parse_media_px(&val).is_some_and(|px| env.viewport_width <= px),
            "min-height" => parse_media_px(&val).is_some_and(|px| env.viewport_height >= px),
            "max-height" => parse_media_px(&val).is_some_and(|px| env.viewport_height <= px),
            "prefers-color-scheme" => match val.as_str() {
                "light" => env.color_scheme == ColorScheme::Light,
                "dark" => env.color_scheme == ColorScheme::Dark,
                _ => false,
            },
            _ => false,
        };
    }
    eval_media_range_feature(inner, env)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeCmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl RangeCmp {
    fn flip(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
            Self::Eq => Self::Eq,
        }
    }

    fn eval(self, lhs: f32, rhs: f32) -> bool {
        match self {
            Self::Lt => lhs < rhs,
            Self::Le => lhs <= rhs,
            Self::Gt => lhs > rhs,
            Self::Ge => lhs >= rhs,
            Self::Eq => (lhs - rhs).abs() <= f32::EPSILON,
        }
    }

    fn is_asc(self) -> bool {
        matches!(self, Self::Lt | Self::Le)
    }

    fn is_desc(self) -> bool {
        matches!(self, Self::Gt | Self::Ge)
    }
}

fn find_next_range_cmp(s: &str) -> Option<(usize, usize, RangeCmp)> {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        let next = bytes.get(i + 1).copied();
        match (bytes[i], next) {
            (b'<', Some(b'=')) => return Some((i, i + 2, RangeCmp::Le)),
            (b'>', Some(b'=')) => return Some((i, i + 2, RangeCmp::Ge)),
            (b'<', _) => return Some((i, i + 1, RangeCmp::Lt)),
            (b'>', _) => return Some((i, i + 1, RangeCmp::Gt)),
            (b'=', _) => return Some((i, i + 1, RangeCmp::Eq)),
            _ => {}
        }
    }
    None
}

fn media_feature_length(name: &str, env: &MediaEnv) -> Option<f32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "width" => Some(env.viewport_width),
        "height" => Some(env.viewport_height),
        _ => None,
    }
}

fn eval_media_range_feature(inner: &str, env: &MediaEnv) -> bool {
    let Some((pos1, end1, op1)) = find_next_range_cmp(inner) else {
        return false;
    };
    let part1 = inner[..pos1].trim();
    let rest = &inner[end1..];
    if let Some((pos2, end2, op2)) = find_next_range_cmp(rest) {
        if !((op1.is_asc() && op2.is_asc()) || (op1.is_desc() && op2.is_desc())) {
            return false;
        }
        let mid = rest[..pos2].trim();
        let part3 = rest[end2..].trim();
        let (Some(lo), Some(actual), Some(hi)) = (
            parse_media_px(part1),
            media_feature_length(mid, env),
            parse_media_px(part3),
        ) else {
            return false;
        };
        return op1.eval(lo, actual) && op2.eval(actual, hi);
    }
    let part2 = rest.trim();
    if let Some(actual) = media_feature_length(part1, env) {
        return parse_media_px(part2).is_some_and(|val| op1.eval(actual, val));
    }
    if let Some(actual) = media_feature_length(part2, env) {
        return parse_media_px(part1).is_some_and(|val| op1.flip().eval(actual, val));
    }
    false
}

fn parse_media_px(value: &str) -> Option<f32> {
    let trimmed = value.trim();
    if let Some(px) = trimmed.strip_suffix("px") {
        let n = px.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    if let Some(em) = trimmed
        .strip_suffix("rem")
        .or_else(|| trimmed.strip_suffix("em"))
    {
        let n = em.trim().parse::<f32>().ok()?;
        let scaled = n * 16.0;
        return scaled.is_finite().then_some(scaled);
    }
    let n = trimmed.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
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

fn split_top_level_and(src: &str) -> Vec<&str> {
    let bytes = src.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut idx = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && idx + 3 <= bytes.len() => {
                let is_and = bytes[idx].eq_ignore_ascii_case(&b'a')
                    && bytes[idx + 1].eq_ignore_ascii_case(&b'n')
                    && bytes[idx + 2].eq_ignore_ascii_case(&b'd');
                let left_ok =
                    idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b')';
                let right_ok = idx + 3 == bytes.len()
                    || bytes[idx + 3].is_ascii_whitespace()
                    || bytes[idx + 3] == b'(';
                if is_and && left_ok && right_ok {
                    let seg = src[start..idx].trim();
                    if !seg.is_empty() {
                        parts.push(seg);
                    }
                    idx += 3;
                    start = idx;
                    continue;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    let tail = src[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_media_queries() {
        let narrow_dark = MediaEnv {
            viewport_width: 600.0,
            viewport_height: 800.0,
            color_scheme: ColorScheme::Dark,
        };
        assert!(media_query_matches(
            "screen and (max-width: 768px)",
            &narrow_dark
        ));
        assert!(!media_query_matches(
            "screen and (min-width: 768px)",
            &narrow_dark
        ));
        assert!(media_query_matches(
            "(prefers-color-scheme: dark)",
            &narrow_dark
        ));
        assert!(!media_query_matches(
            "(prefers-color-scheme: light)",
            &narrow_dark
        ));
        assert!(media_query_matches("not print", &narrow_dark));
        assert!(!media_query_matches("print", &narrow_dark));
        assert!(media_query_matches(
            "print, (min-height: 700px)",
            &narrow_dark
        ));
    }

    #[test]
    fn layer_registry_preserves_first_appearance_order() {
        let mut reg = LayerRegistry::default();
        reg.register_list("base, theme, components", None);
        assert_eq!(reg.register_named("theme"), 1);
        assert_eq!(reg.register_named("base"), 0);
        assert_eq!(reg.register_named("utilities"), 3);
        assert_eq!(reg.register_anon(), 4);
    }

    #[test]
    fn evaluates_media_range_queries() {
        let desktop = MediaEnv {
            viewport_width: 1280.0,
            viewport_height: 720.0,
            color_scheme: ColorScheme::Light,
        };
        assert!(media_query_matches("(width>=768px)", &desktop));
        assert!(media_query_matches("(768px <= width)", &desktop));
        assert!(media_query_matches("(width = 1280px)", &desktop));
        assert!(!media_query_matches("(width < 768px)", &desktop));
        assert!(media_query_matches("(400px <= width <= 1280px)", &desktop));
        assert!(!media_query_matches("(400px < width < 1280px)", &desktop));
        assert!(media_query_matches("(1280px >= width >= 400px)", &desktop));
        assert!(!media_query_matches("(400px <= width >= 200px)", &desktop));
        assert!(media_query_matches("(height >= 600px)", &desktop));
        assert!(!media_query_matches("(height < 600px)", &desktop));
    }
}
