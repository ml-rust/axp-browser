//! CSS custom property (`--*`) resolution and bounded `var()` expansion.

use std::sync::Arc;

use super::style_map::FxHashMap;

/// Maximum recursive `var()` expansion depth.
pub(crate) const MAX_VAR_DEPTH: usize = 16;

/// Maximum output byte length produced by `var()` expansion.
pub(crate) const MAX_VAR_OUTPUT_BYTES: usize = 4_096;

/// Maximum number of `var()` expansion steps allowed per declaration value.
const MAX_VAR_STEPS: usize = 256;

/// Parent-chained delta scope for CSS custom properties (`--*`).
///
/// Elements that declare or override custom properties allocate only their own
/// changed entries in an `FxHashMap`, avoiding cloning the full inherited map.
#[derive(Debug, Clone)]
pub struct CustomPropScope {
    parent: Option<Arc<CustomPropScope>>,
    /// Element-local overrides. `None` shadows a non-inherited `@property`
    /// that has no `initial-value`.
    own: FxHashMap<Arc<str>, Option<Arc<str>>>,
}

impl CustomPropScope {
    /// Wrap a non-empty delta map chained onto an optional `parent` scope.
    #[must_use]
    pub(super) fn new(
        parent: Option<Arc<CustomPropScope>>,
        own: FxHashMap<Arc<str>, Option<Arc<str>>>,
    ) -> Arc<Self> {
        Arc::new(Self { parent, own })
    }

    /// Look up the effective value of `key`, walking from this scope to ancestors.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        let mut current = Some(self);
        while let Some(scope) = current {
            if let Some(entry) = scope.own.get(key) {
                return entry.as_deref();
            }
            current = scope.parent.as_deref();
        }
        None
    }

    /// Materialize all effective `(name, value)` pairs from this scope and its ancestors.
    ///
    /// Child overrides shadow ancestor definitions. Shadowed non-inherited entries
    /// are omitted.
    #[must_use]
    pub fn to_entries(&self) -> Vec<(&str, &str)> {
        let mut seen: FxHashMap<&str, ()> = FxHashMap::default();
        let mut out = Vec::new();
        let mut current = Some(self);
        while let Some(scope) = current {
            for (k, v) in &scope.own {
                if seen.insert(k.as_ref(), ()).is_none()
                    && let Some(val) = v.as_deref()
                {
                    out.push((k.as_ref(), val));
                }
            }
            current = scope.parent.as_deref();
        }
        out
    }

    /// Collect all keys that currently have an effective (non-shadowed) value
    /// in this scope or any ancestor.
    pub(crate) fn for_each_effective_key(&self, mut f: impl FnMut(&str)) {
        let mut seen: FxHashMap<&str, ()> = FxHashMap::default();
        let mut current = Some(self);
        while let Some(scope) = current {
            for (k, v) in &scope.own {
                if seen.insert(k.as_ref(), ()).is_none() && v.is_some() {
                    f(k.as_ref());
                }
            }
            current = scope.parent.as_deref();
        }
    }
}

/// Return `true` if `value` contains an ASCII case-insensitive `var(` call.
pub(crate) fn contains_var_call(value: &str) -> bool {
    find_var_call(value).is_some()
}

/// Resolve all `var(--name[, fallback])` references in `value` using `props`.
///
/// Returns `None` when a reference is unresolved without a fallback, forms a cycle,
/// exceeds `MAX_VAR_DEPTH`, exceeds `MAX_VAR_OUTPUT_BYTES`, exceeds `MAX_VAR_STEPS`,
/// or has malformed syntax.
pub(crate) fn resolve_var_references(
    value: &str,
    props: Option<&CustomPropScope>,
) -> Option<String> {
    if !contains_var_call(value) {
        return Some(value.to_owned());
    }
    let mut out = String::with_capacity(value.len().min(MAX_VAR_OUTPUT_BYTES));
    let mut active = Vec::new();
    let mut remaining_steps = MAX_VAR_STEPS;
    resolve_into(value, props, &mut active, 0, &mut remaining_steps, &mut out)?;
    Some(out)
}

fn resolve_into<'a>(
    input: &'a str,
    props: Option<&'a CustomPropScope>,
    active: &mut Vec<&'a str>,
    depth: usize,
    remaining_steps: &mut usize,
    out: &mut String,
) -> Option<()> {
    let mut rest = input;
    while let Some(var_pos) = find_var_call(rest) {
        if *remaining_steps == 0 {
            return None;
        }
        *remaining_steps -= 1;
        push_bounded(out, &rest[..var_pos])?;
        let args_start = var_pos + 4;
        let close_rel = find_matching_paren(&rest[args_start..])?;
        let inner = &rest[args_start..args_start + close_rel];
        let (raw_name, fallback) = split_first_top_level_comma(inner);
        let name = raw_name.trim();
        if !name.starts_with("--") || name.len() <= 2 {
            return None;
        }
        if depth >= MAX_VAR_DEPTH || active.contains(&name) {
            return None;
        }

        if let Some(raw_val) = props.and_then(|scope| scope.get(name)) {
            active.push(name);
            let res = resolve_into(raw_val, props, active, depth + 1, remaining_steps, out);
            active.pop();
            res?;
        } else {
            let fb = fallback?.trim();
            resolve_into(fb, props, active, depth + 1, remaining_steps, out)?;
        }
        rest = &rest[args_start + close_rel + 1..];
    }
    push_bounded(out, rest)
}

fn push_bounded(out: &mut String, chunk: &str) -> Option<()> {
    if out.len().checked_add(chunk.len())? > MAX_VAR_OUTPUT_BYTES {
        return None;
    }
    out.push_str(chunk);
    Some(())
}

fn find_var_call(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    let mut idx = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }
        if let Some(q) = quote {
            if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            idx += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            idx += 1;
            continue;
        }
        if idx + 4 <= bytes.len()
            && bytes[idx].eq_ignore_ascii_case(&b'v')
            && bytes[idx + 1].eq_ignore_ascii_case(&b'a')
            && bytes[idx + 2].eq_ignore_ascii_case(&b'r')
            && bytes[idx + 3] == b'('
            && (idx == 0 || !is_ident_char(bytes[idx - 1]))
        {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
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
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn split_first_top_level_comma(s: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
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
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return (&s[..idx], Some(&s[idx + 1..])),
            _ => {}
        }
    }
    (s, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, &str)]) -> Arc<CustomPropScope> {
        let mut own = FxHashMap::default();
        for (k, v) in pairs {
            own.insert(Arc::from(*k), Some(Arc::from(*v)));
        }
        CustomPropScope::new(None, own)
    }

    #[test]
    fn custom_prop_scope_inherits_and_overrides_without_mutating_parent() {
        let parent = props(&[("--a", "10px"), ("--b", "var(--a)")]);
        let mut child_own = FxHashMap::default();
        child_own.insert(Arc::from("--a"), Some(Arc::from("24px")));
        child_own.insert(Arc::from("--c"), Some(Arc::from("red")));
        let child = CustomPropScope::new(Some(Arc::clone(&parent)), child_own);

        assert_eq!(parent.get("--a"), Some("10px"));
        assert_eq!(parent.get("--c"), None);
        assert_eq!(child.get("--a"), Some("24px"));
        assert_eq!(child.get("--b"), Some("var(--a)"));
        assert_eq!(child.get("--c"), Some("red"));
        assert_eq!(
            resolve_var_references("var(--b)", Some(&parent)).as_deref(),
            Some("10px")
        );
        assert_eq!(
            resolve_var_references("var(--b)", Some(&child)).as_deref(),
            Some("24px")
        );

        let mut grand_own = FxHashMap::default();
        grand_own.insert(Arc::from("--c"), None);
        let grand = CustomPropScope::new(Some(Arc::clone(&child)), grand_own);
        assert_eq!(grand.get("--c"), None);
        assert_eq!(child.get("--c"), Some("red"));
        let entries = grand.to_entries();
        assert!(entries.contains(&("--a", "24px")));
        assert!(entries.contains(&("--b", "var(--a)")));
        assert!(!entries.iter().any(|(k, _)| *k == "--c"));
    }

    #[test]
    fn resolves_chained_and_fallback_vars() {
        let map = props(&[("--primary", "var(--brand)"), ("--brand", "#112233")]);
        assert_eq!(
            resolve_var_references("var(--primary)", Some(&map)).as_deref(),
            Some("#112233")
        );
        assert_eq!(
            resolve_var_references("var(--missing, var(--brand))", Some(&map)).as_deref(),
            Some("#112233")
        );
        assert_eq!(
            resolve_var_references("1px solid var(--missing, red)", Some(&map)).as_deref(),
            Some("1px solid red")
        );
        assert_eq!(resolve_var_references("var(--missing)", Some(&map)), None);
        assert_eq!(
            resolve_var_references("var(--missing, blue)", None).as_deref(),
            Some("blue")
        );
    }

    #[test]
    fn rejects_cycles_and_billion_laughs_expansion() {
        let cycle = props(&[("--a", "var(--b)"), ("--b", "var(--a)")]);
        assert_eq!(resolve_var_references("var(--a)", Some(&cycle)), None);

        let mut bomb_own = FxHashMap::default();
        bomb_own.insert(Arc::from("--x0"), Some(Arc::from("0123456789abcdef")));
        for i in 1..=12 {
            bomb_own.insert(
                Arc::from(format!("--x{i}")),
                Some(Arc::from(format!("var(--x{}) var(--x{})", i - 1, i - 1))),
            );
        }
        let bomb = CustomPropScope::new(None, bomb_own);
        assert_eq!(resolve_var_references("var(--x12)", Some(&bomb)), None);

        let mut empty_own = FxHashMap::default();
        empty_own.insert(Arc::from("--e0"), Some(Arc::from("")));
        for i in 1..=10 {
            empty_own.insert(
                Arc::from(format!("--e{i}")),
                Some(Arc::from(format!("var(--e{})var(--e{})", i - 1, i - 1))),
            );
        }
        let empty_bomb = CustomPropScope::new(None, empty_own);
        assert_eq!(
            resolve_var_references("var(--e10)", Some(&empty_bomb)),
            None
        );
    }

    #[test]
    fn preserves_non_var_ident_prefixes_and_quoted_strings() {
        assert_eq!(
            resolve_var_references("myvar(--x)", None).as_deref(),
            Some("myvar(--x)")
        );
        assert_eq!(
            resolve_var_references("\"var(--foo)\"", None).as_deref(),
            Some("\"var(--foo)\"")
        );
        assert_eq!(
            resolve_var_references("'escaped \\' var(--foo)'", None).as_deref(),
            Some("'escaped \\' var(--foo)'")
        );
    }
}
