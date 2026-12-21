//! CSS Nesting flattening (`&` parent selector substitution and implicit descendant nesting).

/// Split a style rule block body into `(direct_declarations, nested_blocks)`.
///
/// Each entry in `nested_blocks` is `(prelude, block_body)` for either a nested selector
/// rule or a nested `@media`/`@supports`/`@container`/`@scope` rule.
#[must_use]
pub(super) fn split_style_block(block: &str) -> (String, Vec<(String, String)>) {
    let mut decls = String::new();
    let mut nested = Vec::new();
    let chars: Vec<(usize, char)> = block.char_indices().collect();
    let mut i = 0usize;
    let mut seg_start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match ch {
            '/' if chars.get(i + 1).is_some_and(|&(_, next)| next == '*') => {
                i = skip_comment(&chars, i + 2);
                continue;
            }
            '"' | '\'' => quote = Some(ch),
            ';' => {
                let end = byte_idx + ch.len_utf8();
                decls.push_str(&block[seg_start..end]);
                seg_start = end;
            }
            '{' => {
                let prelude = strip_css_comments(&block[seg_start..byte_idx]);
                if let Some((body, next_i)) = scan_braced_body(block, &chars, i + 1) {
                    if !prelude.is_empty() {
                        nested.push((prelude, body));
                    }
                    i = next_i;
                    seg_start = chars.get(i).map_or(block.len(), |&(b, _)| b);
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if seg_start < block.len() {
        decls.push_str(&block[seg_start..]);
    }
    (decls, nested)
}

fn skip_comment(chars: &[(usize, char)], start_idx: usize) -> usize {
    let mut i = start_idx;
    while i < chars.len() {
        if chars[i].1 == '*' && chars.get(i + 1).is_some_and(|&(_, next)| next == '/') {
            return i + 2;
        }
        i += 1;
    }
    chars.len()
}

fn strip_css_comments(input: &str) -> String {
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut out = String::with_capacity(input.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < chars.len() {
        let (_, ch) = chars[i];
        if escaped {
            out.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && chars.get(i + 1).is_some_and(|&(_, next)| next == '*') {
            i = skip_comment(&chars, i + 2);
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out.trim().to_owned()
}

fn scan_braced_body(
    block: &str,
    chars: &[(usize, char)],
    start_idx: usize,
) -> Option<(String, usize)> {
    let body_start = chars.get(start_idx)?.0;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = start_idx;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match ch {
            '/' if chars.get(i + 1).is_some_and(|&(_, next)| next == '*') => {
                i = skip_comment(chars, i + 2);
                continue;
            }
            '"' | '\'' => quote = Some(ch),
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((block[body_start..byte_idx].to_owned(), i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Resolve a nested selector list against its parent selector list using CSS Nesting rules.
///
/// - If a nested selector contains `&` outside quoted strings, every unquoted `&` is replaced
///   with the parent selector (wrapped in `:is(...)` when the parent is a comma-separated list).
/// - Otherwise, the nested selector is treated as an implicit descendant (`parent nested`).
#[must_use]
pub(super) fn resolve_nested_selector(parent: &str, nested: &str) -> String {
    let parent_trimmed = parent.trim();
    let parent_sub = if has_top_level_comma(parent_trimmed) {
        format!(":is({parent_trimmed})")
    } else {
        parent_trimmed.to_owned()
    };

    let mut resolved = Vec::new();
    for raw in super::values::split_top_level_commas(nested) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let (replaced, had_ampersand) = replace_ampersand_outside_quotes(part, &parent_sub);
        if had_ampersand {
            resolved.push(replaced);
        } else {
            resolved.push(format!("{parent_sub} {part}"));
        }
    }
    resolved.join(", ")
}

fn replace_ampersand_outside_quotes(part: &str, parent_sub: &str) -> (String, bool) {
    let mut out = String::with_capacity(part.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut had_ampersand = false;

    for ch in part.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                out.push(ch);
            }
            '&' => {
                had_ampersand = true;
                out.push_str(parent_sub);
            }
            _ => out.push(ch),
        }
    }
    (out, had_ampersand)
}

fn has_top_level_comma(s: &str) -> bool {
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_declarations_and_nested_blocks() {
        let block = r#"
            color: red;
            & .child { font-size: 12px; }
            &:hover { color: blue; }
            padding: 4px;
        "#;
        let (decls, nested) = split_style_block(block);
        assert!(decls.contains("color: red;"));
        assert!(decls.contains("padding: 4px;"));
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].0, "& .child");
        assert_eq!(nested[1].0, "&:hover");
    }

    #[test]
    fn substitutes_ampersand_and_implicit_descendant() {
        assert_eq!(resolve_nested_selector(".card", "&:hover"), ".card:hover");
        assert_eq!(resolve_nested_selector(".card", "&.active"), ".card.active");
        assert_eq!(resolve_nested_selector(".card", ".title"), ".card .title");
        assert_eq!(resolve_nested_selector(".card", "> span"), ".card > span");
        assert_eq!(resolve_nested_selector(".a, .b", "& .x"), ":is(.a, .b) .x");
        assert_eq!(
            resolve_nested_selector(".card", r#"[data-x="a&b"]"#),
            r#".card [data-x="a&b"]"#
        );
        assert_eq!(
            resolve_nested_selector(".card", r#"&[data-x="a&b"]"#),
            r#".card[data-x="a&b"]"#
        );
    }

    #[test]
    fn skips_comments_when_splitting_style_block() {
        let block = "color: red; /* } .fake { */ & .child { padding: 4px; }";
        let (decls, nested) = split_style_block(block);
        assert!(decls.contains("color: red;"));
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].0, "& .child");
    }
}
