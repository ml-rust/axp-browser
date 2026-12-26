//! CSS `@font-face` rule parsing, `unicode-range` matching, and face registry.

/// Inclusive Unicode codepoint interval declared by `@font-face { unicode-range: ... }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnicodeRange {
    /// First codepoint in the range (inclusive, `<= 0x10FFFF`).
    pub start: u32,
    /// Last codepoint in the range (inclusive, `<= 0x10FFFF`).
    pub end: u32,
}

impl UnicodeRange {
    /// Return `true` when `ch` falls within `[self.start, self.end]`.
    #[must_use]
    pub fn contains(self, ch: char) -> bool {
        let cp = ch as u32;
        cp >= self.start && cp <= self.end
    }
}

/// Loading lifecycle state for a registered `@font-face`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FontFaceLoadState {
    /// Face has been constructed but loading has not started yet.
    Unloaded,
    /// Face has been declared and its bytes are being fetched or decoded.
    #[default]
    Loading,
    /// Face bytes are loaded and ready for shaping and rasterization.
    Loaded,
    /// Fetching or decoding the face failed.
    Error,
}

/// Single font source entry inside an `@font-face` `src` descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontFaceSrc {
    /// Remote or relative font URL with an optional CSS `format(...)` hint.
    Url {
        /// Raw URL string from `url(...)`.
        url: String,
        /// Optional format hint (for example `"woff2"`, `"truetype"`, `"opentype"`).
        format: Option<String>,
    },
    /// Locally installed system font name from `local(...)`.
    Local(String),
}

/// Parsed CSS `@font-face` rule descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFaceRule {
    /// Unquoted CSS `font-family` name.
    pub family: String,
    /// Ordered list of `src` descriptors.
    pub sources: Vec<FontFaceSrc>,
    /// Minimum CSS font weight (`100..=900`).
    pub weight_min: u16,
    /// Maximum CSS font weight (`100..=900`, equal to `weight_min` for static faces).
    pub weight_max: u16,
    /// Whether this face is italic or oblique.
    pub italic: bool,
    /// Minimum CSS font stretch percentage (default `100.0`).
    pub stretch_min: f32,
    /// Maximum CSS font stretch percentage (default `100.0`).
    pub stretch_max: f32,
    /// Optional `unicode-range` intervals. Empty means all codepoints match.
    pub unicode_ranges: Vec<UnicodeRange>,
    /// Current loading state.
    pub load_state: FontFaceLoadState,
    /// Optional loaded TrueType/OpenType bytes.
    pub bytes: Option<Vec<u8>>,
}

impl FontFaceRule {
    /// Return `true` when `ch` is covered by this face's `unicode-range`.
    #[must_use]
    pub fn covers_char(&self, ch: char) -> bool {
        if self.unicode_ranges.is_empty() {
            return true;
        }
        self.unicode_ranges.iter().any(|range| range.contains(ch))
    }

    /// Return the distance between `target_weight` and `[weight_min, weight_max]`.
    #[must_use]
    pub fn weight_distance(&self, target_weight: u16) -> u16 {
        if target_weight < self.weight_min {
            self.weight_min.saturating_sub(target_weight)
        } else if target_weight > self.weight_max {
            target_weight.saturating_sub(self.weight_max)
        } else {
            0
        }
    }

    /// Return the preferred `url(...)` source, ranking `woff2` > `woff` > `truetype`/`opentype`.
    #[must_use]
    pub fn preferred_font_src_url(&self) -> Option<&str> {
        let mut best: Option<(u8, &str)> = None;
        for src in &self.sources {
            let FontFaceSrc::Url { url, format } = src else {
                continue;
            };
            let trimmed = url.trim();
            if trimmed.is_empty() {
                continue;
            }
            let rank = font_src_format_rank(trimmed, format.as_deref());
            if best.is_none_or(|(best_rank, _)| rank < best_rank) {
                best = Some((rank, trimmed));
            }
        }
        best.map(|(_, url)| url)
    }
}

fn font_src_format_rank(url: &str, format: Option<&str>) -> u8 {
    if let Some(fmt) = format {
        let lower = fmt.trim().to_ascii_lowercase();
        if lower == "woff2" {
            return 0;
        }
        if lower == "woff" {
            return 1;
        }
        if lower == "truetype" || lower == "opentype" {
            return 2;
        }
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if path.ends_with(".woff2") {
        0
    } else if path.ends_with(".woff") {
        1
    } else if path.ends_with(".ttf") || path.ends_with(".otf") {
        2
    } else {
        3
    }
}

/// Registry of parsed `@font-face` rules tracking loading/loaded state and face resolution.
#[derive(Debug, Default, Clone)]
pub struct FontFaceRegistry {
    faces: Vec<FontFaceRule>,
}

impl FontFaceRegistry {
    /// Create an empty `@font-face` registry.
    #[must_use]
    pub fn new() -> Self {
        Self { faces: Vec::new() }
    }

    /// Register a parsed [`FontFaceRule`].
    pub fn register(&mut self, rule: FontFaceRule) {
        self.faces.push(rule);
    }

    /// Parse a raw `@font-face` declaration block and register it if valid.
    pub fn register_from_block(&mut self, block: &str) -> bool {
        if let Some(rule) = parse_font_face_rule(block) {
            self.faces.push(rule);
            return true;
        }
        false
    }

    /// Return all registered faces in insertion order.
    #[must_use]
    pub fn faces(&self) -> &[FontFaceRule] {
        &self.faces
    }

    /// Mark the first matching face for `(family, weight, italic)` as loaded with `bytes`.
    pub fn mark_loaded(&mut self, family: &str, weight: u16, italic: bool, bytes: Vec<u8>) -> bool {
        for face in &mut self.faces {
            if face.family.eq_ignore_ascii_case(family)
                && face.italic == italic
                && face.weight_distance(weight) == 0
            {
                face.bytes = Some(bytes);
                face.load_state = FontFaceLoadState::Loaded;
                return true;
            }
        }
        false
    }

    /// Mark matching faces for `(family, weight, italic)` as failed.
    pub fn mark_error(&mut self, family: &str, weight: u16, italic: bool) -> bool {
        let mut updated = false;
        for face in &mut self.faces {
            if face.family.eq_ignore_ascii_case(family)
                && face.italic == italic
                && face.weight_distance(weight) == 0
            {
                face.load_state = FontFaceLoadState::Error;
                face.bytes = None;
                updated = true;
            }
        }
        updated
    }

    /// Resolve the best matching face for `(family, weight, italic, ch)`.
    ///
    /// Prefers loaded faces over loading faces, exact italic match, smallest weight distance,
    /// and matching `unicode-range`. Faces in [`FontFaceLoadState::Error`] are skipped.
    #[must_use]
    pub fn resolve(
        &self,
        family: &str,
        weight: u16,
        italic: bool,
        ch: char,
    ) -> Option<&FontFaceRule> {
        let mut best: Option<((u8, u8, u16), &FontFaceRule)> = None;
        for face in &self.faces {
            if face.load_state == FontFaceLoadState::Error
                || !face.family.eq_ignore_ascii_case(family)
                || !face.covers_char(ch)
            {
                continue;
            }
            let state_rank = u8::from(face.load_state != FontFaceLoadState::Loaded);
            let style_rank = u8::from(face.italic != italic);
            let weight_dist = face.weight_distance(weight);
            let key = (state_rank, style_rank, weight_dist);
            if best.is_none_or(|(best_key, _)| key < best_key) {
                best = Some((key, face));
            }
        }
        best.map(|(_, face)| face)
    }

    /// Return mutable access to all registered faces in insertion order.
    pub fn faces_mut(&mut self) -> &mut [FontFaceRule] {
        &mut self.faces
    }

    /// Return `true` when an identical `(family, weight_min, weight_max, italic, preferred_url)`
    /// face is already registered.
    #[must_use]
    pub fn contains_rule(&self, rule: &FontFaceRule) -> bool {
        let pref = rule.preferred_font_src_url();
        self.faces.iter().any(|existing| {
            existing.family.eq_ignore_ascii_case(&rule.family)
                && existing.weight_min == rule.weight_min
                && existing.weight_max == rule.weight_max
                && existing.italic == rule.italic
                && existing.preferred_font_src_url() == pref
        })
    }

    /// Mark all faces matching `raw_or_resolved_url` as loaded with `bytes`.
    pub fn mark_loaded_by_url(
        &mut self,
        mut matches_url: impl FnMut(&str) -> bool,
        bytes: &[u8],
    ) -> usize {
        let mut count = 0usize;
        for face in &mut self.faces {
            let hit = face.sources.iter().any(|src| match src {
                FontFaceSrc::Url { url, .. } => matches_url(url.trim()),
                FontFaceSrc::Local(_) => false,
            });
            if hit {
                face.bytes = Some(bytes.to_vec());
                face.load_state = FontFaceLoadState::Loaded;
                count += 1;
            }
        }
        count
    }

    /// Mark all faces matching `raw_or_resolved_url` as failed.
    pub fn mark_error_by_url(&mut self, mut matches_url: impl FnMut(&str) -> bool) -> usize {
        let mut count = 0usize;
        for face in &mut self.faces {
            let hit = face.sources.iter().any(|src| match src {
                FontFaceSrc::Url { url, .. } => matches_url(url.trim()),
                FontFaceSrc::Local(_) => false,
            });
            if hit {
                face.bytes = None;
                face.load_state = FontFaceLoadState::Error;
                count += 1;
            }
        }
        count
    }

    /// Resolve the best matching loaded face bytes for `(family, weight, italic, ch)`.
    #[must_use]
    pub fn resolve_bytes(
        &self,
        family: &str,
        weight: u16,
        italic: bool,
        ch: char,
    ) -> Option<&[u8]> {
        let face = self.resolve(family, weight, italic, ch)?;
        if face.load_state == FontFaceLoadState::Loaded {
            face.bytes.as_deref()
        } else {
            None
        }
    }

    /// Resolve the best matching loaded face bytes for `(family, weight, italic)` covering `text`.
    ///
    /// Honors `unicode-range` by preferring loaded faces that cover the non-whitespace characters
    /// of `text`. Returns `None` when no loaded face for `family` covers any character in `text`.
    #[must_use]
    pub fn resolve_bytes_for_text(
        &self,
        family: &str,
        weight: u16,
        italic: bool,
        text: &str,
    ) -> Option<&[u8]> {
        if text.is_empty() {
            return self.resolve_style_bytes(family, weight, italic);
        }
        let has_non_ws = text.chars().any(|c| !c.is_whitespace());
        let mut best_key: Option<(usize, u8, u16)> = None;
        let mut best_bytes: Option<&[u8]> = None;
        for face in &self.faces {
            if face.load_state != FontFaceLoadState::Loaded
                || !face.family.eq_ignore_ascii_case(family)
            {
                continue;
            }
            let Some(bytes) = face.bytes.as_deref() else {
                continue;
            };
            let missing = if face.unicode_ranges.is_empty() {
                0
            } else {
                let (mut covered, mut missed) = (0usize, 0usize);
                for ch in text.chars() {
                    if has_non_ws && ch.is_whitespace() {
                        continue;
                    }
                    if face.covers_char(ch) {
                        covered += 1;
                    } else {
                        missed += 1;
                    }
                }
                if covered == 0 {
                    continue;
                }
                missed
            };
            let style_rank = u8::from(face.italic != italic);
            let weight_dist = face.weight_distance(weight);
            let key = (missing, style_rank, weight_dist);
            if best_key.is_none_or(|prev| key < prev) {
                best_key = Some(key);
                best_bytes = Some(bytes);
                if key == (0, 0, 0) {
                    break;
                }
            }
        }
        best_bytes
    }

    /// Resolve the best matching loaded face bytes for a CSS `font-family` list,
    /// `(weight, italic)`, and optional `text` (honoring `unicode-range`).
    #[must_use]
    pub fn resolve_family_list_for_text(
        &self,
        family_list: &str,
        weight: u16,
        italic: bool,
        text: Option<&str>,
    ) -> Option<&[u8]> {
        for raw in family_list.split(',') {
            let cand = strip_quotes(raw);
            if cand.is_empty() {
                continue;
            }
            let resolved = match text {
                Some(t) => self.resolve_bytes_for_text(cand, weight, italic, t),
                None => self.resolve_style_bytes(cand, weight, italic),
            };
            if let Some(bytes) = resolved {
                return Some(bytes);
            }
        }
        None
    }

    /// Resolve the best matching loaded face bytes for `(family, weight, italic)` regardless of glyph.
    ///
    /// Prefers faces covering basic Latin (`'a'`) over script-restricted subsets such as Cyrillic.
    #[must_use]
    pub fn resolve_style_bytes(&self, family: &str, weight: u16, italic: bool) -> Option<&[u8]> {
        let mut best_key: Option<(u8, u8, u16)> = None;
        let mut best_bytes: Option<&[u8]> = None;
        for face in &self.faces {
            if face.load_state != FontFaceLoadState::Loaded
                || !face.family.eq_ignore_ascii_case(family)
            {
                continue;
            }
            let Some(bytes) = face.bytes.as_deref() else {
                continue;
            };
            let latin_rank = u8::from(!face.covers_char('a'));
            let style_rank = u8::from(face.italic != italic);
            let weight_dist = face.weight_distance(weight);
            let key = (latin_rank, style_rank, weight_dist);
            if best_key.is_none_or(|prev| key < prev) {
                best_key = Some(key);
                best_bytes = Some(bytes);
            }
        }
        best_bytes
    }
}

/// Parse an `@font-face` declaration block body (without outer `{}`).
#[must_use]
pub fn parse_font_face_rule(block: &str) -> Option<FontFaceRule> {
    let mut family: Option<String> = None;
    let mut sources: Vec<FontFaceSrc> = Vec::new();
    let mut weight_min = 400u16;
    let mut weight_max = 400u16;
    let mut italic = false;
    let mut stretch_min = 100.0f32;
    let mut stretch_max = 100.0f32;
    let mut unicode_ranges = Vec::new();

    for raw_decl in split_outside_quotes(block, ';') {
        let decl = raw_decl.trim();
        let Some((raw_prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        match prop.as_str() {
            "font-family" => {
                let unquoted = strip_quotes(val);
                if !unquoted.is_empty() {
                    family = Some(unquoted.to_owned());
                }
            }
            "src" => {
                sources.extend(parse_font_face_src(val));
            }
            "font-weight" => {
                if let Some((lo, hi)) = parse_weight_range(val) {
                    weight_min = lo;
                    weight_max = hi;
                }
            }
            "font-style" => {
                let lower = val.to_ascii_lowercase();
                italic = lower.contains("italic") || lower.contains("oblique");
            }
            "font-stretch" => {
                if let Some((lo, hi)) = parse_stretch_range(val) {
                    stretch_min = lo;
                    stretch_max = hi;
                }
            }
            "unicode-range" => {
                unicode_ranges.extend(parse_unicode_range(val));
            }
            _ => {}
        }
    }

    let family = family?;
    Some(FontFaceRule {
        family,
        sources,
        weight_min,
        weight_max,
        italic,
        stretch_min,
        stretch_max,
        unicode_ranges,
        load_state: FontFaceLoadState::Loading,
        bytes: None,
    })
}

/// Parse a CSS `unicode-range` descriptor into inclusive codepoint intervals.
///
/// Supports single codepoints (`U+0025`), explicit ranges (`U+0000-00FF`),
/// and wildcard ranges (`U+4??` -> `U+400-4FF`).
#[must_use]
pub fn parse_unicode_range(raw: &str) -> Vec<UnicodeRange> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let token = part.trim();
        let Some(body) = token
            .strip_prefix("U+")
            .or_else(|| token.strip_prefix("u+"))
        else {
            continue;
        };
        if let Some((start_hex, end_hex)) = body.split_once('-') {
            let Some(start) = parse_hex_cp(start_hex.trim()) else {
                continue;
            };
            let Some(end) = parse_hex_cp(end_hex.trim()) else {
                continue;
            };
            if start <= end && end <= 0x10_FFFF {
                out.push(UnicodeRange { start, end });
            }
            continue;
        }
        if body.contains('?') {
            let start_hex = body.replace('?', "0");
            let end_hex = body.replace('?', "F");
            if let (Some(start), Some(end)) = (parse_hex_cp(&start_hex), parse_hex_cp(&end_hex))
                && start <= end
            {
                out.push(UnicodeRange {
                    start,
                    end: end.min(0x10_FFFF),
                });
            }
            continue;
        }
        if let Some(cp) = parse_hex_cp(body.trim())
            && cp <= 0x10_FFFF
        {
            out.push(UnicodeRange { start: cp, end: cp });
        }
    }
    out
}

fn parse_hex_cp(hex: &str) -> Option<u32> {
    if hex.is_empty() || hex.len() > 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn parse_font_face_src(val: &str) -> Vec<FontFaceSrc> {
    let mut out = Vec::new();
    for item in split_outside_quotes(val, ',') {
        let trimmed = item.trim();
        if let Some(local_name) = extract_fn_arg(trimmed, "local") {
            let name = strip_quotes(local_name);
            if !name.is_empty() {
                out.push(FontFaceSrc::Local(name.to_owned()));
            }
            continue;
        }
        if let Some(raw_url) = extract_fn_arg(trimmed, "url") {
            let url = strip_quotes(raw_url);
            if url.is_empty() {
                continue;
            }
            let format = extract_fn_arg(trimmed, "format")
                .map(strip_quotes)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            out.push(FontFaceSrc::Url {
                url: url.to_owned(),
                format,
            });
        }
    }
    out
}

fn parse_weight_range(val: &str) -> Option<(u16, u16)> {
    let tokens: Vec<&str> = val.split_ascii_whitespace().collect();
    let first = parse_single_weight(tokens.first()?)?;
    if let Some(second_raw) = tokens.get(1) {
        let second = parse_single_weight(second_raw)?;
        return Some((first.min(second), first.max(second)));
    }
    Some((first, first))
}

fn parse_single_weight(tok: &str) -> Option<u16> {
    if tok.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if tok.eq_ignore_ascii_case("bold") {
        return Some(700);
    }
    let n = tok.parse::<u16>().ok()?;
    (100..=900).contains(&n).then_some(n)
}

fn parse_stretch_range(val: &str) -> Option<(f32, f32)> {
    let tokens: Vec<&str> = val.split_ascii_whitespace().collect();
    let first = parse_stretch_pct(tokens.first()?)?;
    if let Some(second_raw) = tokens.get(1) {
        let second = parse_stretch_pct(second_raw)?;
        return Some((first.min(second), first.max(second)));
    }
    Some((first, first))
}

fn parse_stretch_pct(tok: &str) -> Option<f32> {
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

fn strip_quotes(raw: &str) -> &str {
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

fn extract_fn_arg<'a>(src: &'a str, fn_name: &str) -> Option<&'a str> {
    let lower = src.to_ascii_lowercase();
    let needle = format!("{fn_name}(");
    let mut search_from = 0usize;
    let start = loop {
        let rel = lower.get(search_from..)?.find(&needle)?;
        let pos = search_from + rel;
        let boundary_ok = lower[..pos]
            .chars()
            .next_back()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
        if boundary_ok {
            break pos + needle.len();
        }
        search_from = pos + 1;
    };
    let rest = src.get(start..)?;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ')' {
            return Some(rest[..idx].trim());
        }
    }
    None
}

fn split_outside_quotes(src: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in src.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == delim {
            parts.push(&src[start..idx]);
            start = idx + delim.len_utf8();
        }
    }
    parts.push(&src[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unicode_ranges_and_matches_codepoints() {
        let ranges = parse_unicode_range("U+0025, U+0041-005A, U+4??");
        assert_eq!(ranges.len(), 3);
        assert!(ranges[0].contains('%'));
        assert!(!ranges[0].contains('A'));
        assert!(ranges[1].contains('M'));
        assert!(!ranges[1].contains('a'));
        assert!(ranges[2].contains('\u{0400}'));
        assert!(ranges[2].contains('\u{04FF}'));
        assert!(!ranges[2].contains('\u{0500}'));
    }

    #[test]
    fn parses_font_face_rule_descriptors() {
        let block = r#"
            font-family: "Inter Var";
            src: local("Inter"), url("https://cdn.example/inter.woff2") format("woff2");
            font-weight: 100 900;
            font-style: italic;
            font-stretch: 75% 125%;
            unicode-range: U+0000-00FF, U+20AC;
        "#;
        let rule = parse_font_face_rule(block).expect("valid font-face");
        assert_eq!(rule.family, "Inter Var");
        assert_eq!(rule.weight_min, 100);
        assert_eq!(rule.weight_max, 900);
        assert!(rule.italic);
        assert_eq!(rule.stretch_min, 75.0);
        assert_eq!(rule.stretch_max, 125.0);
        assert_eq!(rule.sources.len(), 2);
        assert_eq!(rule.sources[0], FontFaceSrc::Local("Inter".to_owned()));
        assert_eq!(
            rule.sources[1],
            FontFaceSrc::Url {
                url: "https://cdn.example/inter.woff2".to_owned(),
                format: Some("woff2".to_owned()),
            }
        );
        assert!(rule.covers_char('A'));
        assert!(rule.covers_char('€'));
        assert!(!rule.covers_char('中'));
    }

    #[test]
    fn registry_prefers_loaded_and_matching_unicode_range() {
        let mut reg = FontFaceRegistry::new();
        assert!(reg.register_from_block(
            r#"
            font-family: "MyFont";
            src: url("/latin.ttf");
            font-weight: 400;
            unicode-range: U+0000-00FF;
        "#
        ));
        assert!(reg.register_from_block(
            r#"
            font-family: "MyFont";
            src: url("/bold.ttf");
            font-weight: 700;
            unicode-range: U+0000-00FF;
        "#
        ));
        assert!(reg.register_from_block(
            r#"
            font-family: "MyFont";
            src: url("/cjk.ttf");
            font-weight: 400;
            unicode-range: U+4E00-9FFF;
        "#
        ));

        assert!(reg.mark_loaded("MyFont", 400, false, vec![1, 2, 3]));
        let latin = reg.resolve("myfont", 400, false, 'a').expect("latin face");
        assert_eq!(latin.weight_min, 400);
        assert_eq!(latin.load_state, FontFaceLoadState::Loaded);

        let cjk = reg.resolve("MyFont", 400, false, '中').expect("cjk face");
        assert_eq!(cjk.load_state, FontFaceLoadState::Loading);
        assert!(reg.resolve_bytes("MyFont", 400, false, '中').is_none());

        assert!(reg.mark_loaded("MyFont", 700, false, vec![4, 5, 6]));
        assert_eq!(
            reg.resolve_bytes("MyFont", 650, false, 'a'),
            Some([4u8, 5, 6].as_slice())
        );

        assert!(reg.mark_error("MyFont", 700, false));
        assert_eq!(
            reg.resolve_bytes("MyFont", 650, false, 'a'),
            Some([1u8, 2, 3].as_slice())
        );
    }

    #[test]
    fn resolve_bytes_for_text_honors_unicode_range_over_insertion_order() {
        let mut reg = FontFaceRegistry::new();
        assert!(reg.register_from_block(
            r#"
            font-family: "WebSans";
            src: url("https://cdn.example/cyrillic.woff2");
            font-weight: 400;
            unicode-range: U+0400-045F;
        "#
        ));
        assert!(reg.register_from_block(
            r#"
            font-family: "WebSans";
            src: url("https://cdn.example/latin.woff2");
            font-weight: 400;
            unicode-range: U+0000-00FF;
        "#
        ));
        assert_eq!(
            reg.mark_loaded_by_url(|u| u.ends_with("cyrillic.woff2"), &[0xC1, 0xC2]),
            1
        );
        assert_eq!(
            reg.mark_loaded_by_url(|u| u.ends_with("latin.woff2"), &[0x41, 0x42]),
            1
        );

        assert_eq!(
            reg.resolve_bytes_for_text("WebSans", 400, false, "Hello"),
            Some([0x41u8, 0x42].as_slice())
        );
        assert_eq!(
            reg.resolve_bytes_for_text("WebSans", 400, false, "Привет"),
            Some([0xC1u8, 0xC2].as_slice())
        );
        assert_eq!(
            reg.resolve_style_bytes("WebSans", 400, false),
            Some([0x41u8, 0x42].as_slice())
        );
    }
}
