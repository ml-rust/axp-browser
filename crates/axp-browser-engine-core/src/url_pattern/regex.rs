//! Bounded pure-Rust regex subset used by custom `URLPattern` groups.

use super::compiler::MAX_MATCH_STEPS;
use super::pattern::UrlPatternError;

#[derive(Debug, Clone)]
pub(super) struct RegexExpr {
    branches: Vec<Vec<RegexItem>>,
}

#[derive(Debug, Clone)]
struct RegexItem {
    atom: RegexAtom,
    min: usize,
    max: Option<usize>,
}

#[derive(Debug, Clone)]
enum RegexAtom {
    Any,
    Literal(char),
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Group(RegexExpr),
}

#[derive(Debug, Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Digit,
    Word,
    Space,
}

pub(super) fn parse_regex(src: &str) -> Result<RegexExpr, UrlPatternError> {
    let chars: Vec<char> = src.chars().collect();
    let mut pos = 0usize;
    let expr = parse_regex_expr(&chars, &mut pos, false)?;
    if pos != chars.len() {
        return Err(UrlPatternError::InvalidPattern(
            "unexpected character in regex".to_owned(),
        ));
    }
    Ok(expr)
}

fn parse_regex_expr(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
) -> Result<RegexExpr, UrlPatternError> {
    let mut branches = Vec::new();
    let mut current = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == ')' && in_group {
            *pos += 1;
            branches.push(current);
            return Ok(RegexExpr { branches });
        }
        if ch == '|' {
            *pos += 1;
            branches.push(std::mem::take(&mut current));
            continue;
        }
        let atom = parse_regex_atom(chars, pos)?;
        let (min, max) = parse_regex_quantifier(chars, pos)?;
        current.push(RegexItem { atom, min, max });
    }
    if in_group {
        return Err(UrlPatternError::InvalidPattern(
            "unclosed '(' in regex".to_owned(),
        ));
    }
    branches.push(current);
    Ok(RegexExpr { branches })
}

fn parse_regex_atom(chars: &[char], pos: &mut usize) -> Result<RegexAtom, UrlPatternError> {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '.' => Ok(RegexAtom::Any),
        '(' => Ok(RegexAtom::Group(parse_regex_expr(chars, pos, true)?)),
        '[' => parse_char_class(chars, pos),
        '\\' => parse_escape_atom(chars, pos),
        _ => Ok(RegexAtom::Literal(ch)),
    }
}

fn parse_escape_atom(chars: &[char], pos: &mut usize) -> Result<RegexAtom, UrlPatternError> {
    let esc = chars
        .get(*pos)
        .copied()
        .ok_or_else(|| UrlPatternError::InvalidPattern("trailing backslash in regex".to_owned()))?;
    *pos += 1;
    Ok(match esc {
        'd' => RegexAtom::Class {
            negated: false,
            items: vec![ClassItem::Digit],
        },
        'D' => RegexAtom::Class {
            negated: true,
            items: vec![ClassItem::Digit],
        },
        'w' => RegexAtom::Class {
            negated: false,
            items: vec![ClassItem::Word],
        },
        'W' => RegexAtom::Class {
            negated: true,
            items: vec![ClassItem::Word],
        },
        's' => RegexAtom::Class {
            negated: false,
            items: vec![ClassItem::Space],
        },
        'S' => RegexAtom::Class {
            negated: true,
            items: vec![ClassItem::Space],
        },
        other => RegexAtom::Literal(other),
    })
}

fn parse_char_class(chars: &[char], pos: &mut usize) -> Result<RegexAtom, UrlPatternError> {
    let negated = if chars.get(*pos) == Some(&'^') {
        *pos += 1;
        true
    } else {
        false
    };
    let mut items = Vec::new();
    while *pos < chars.len() && chars[*pos] != ']' {
        let first = read_class_char(chars, pos)?;
        if chars.get(*pos) == Some(&'-') && chars.get(*pos + 1).is_some_and(|&c| c != ']') {
            *pos += 1;
            let last = read_class_char(chars, pos)?;
            items.push(ClassItem::Range(first, last));
        } else {
            items.push(ClassItem::Single(first));
        }
    }
    if chars.get(*pos) != Some(&']') {
        return Err(UrlPatternError::InvalidPattern(
            "unclosed '[' in regex".to_owned(),
        ));
    }
    *pos += 1;
    Ok(RegexAtom::Class { negated, items })
}

fn read_class_char(chars: &[char], pos: &mut usize) -> Result<char, UrlPatternError> {
    let ch = chars[*pos];
    *pos += 1;
    if ch == '\\' {
        let esc = chars.get(*pos).copied().ok_or_else(|| {
            UrlPatternError::InvalidPattern("trailing backslash in class".to_owned())
        })?;
        *pos += 1;
        Ok(esc)
    } else {
        Ok(ch)
    }
}

fn parse_regex_quantifier(
    chars: &[char],
    pos: &mut usize,
) -> Result<(usize, Option<usize>), UrlPatternError> {
    match chars.get(*pos) {
        Some('?') => {
            *pos += 1;
            Ok((0, Some(1)))
        }
        Some('*') => {
            *pos += 1;
            Ok((0, None))
        }
        Some('+') => {
            *pos += 1;
            Ok((1, None))
        }
        Some('{') => {
            *pos += 1;
            let min = read_usize(chars, pos).ok_or_else(|| {
                UrlPatternError::InvalidPattern("invalid quantifier lower bound".to_owned())
            })?;
            let max = if chars.get(*pos) == Some(&',') {
                *pos += 1;
                if chars.get(*pos) == Some(&'}') {
                    None
                } else {
                    Some(read_usize(chars, pos).ok_or_else(|| {
                        UrlPatternError::InvalidPattern("invalid quantifier upper bound".to_owned())
                    })?)
                }
            } else {
                Some(min)
            };
            if chars.get(*pos) != Some(&'}') {
                return Err(UrlPatternError::InvalidPattern(
                    "unclosed '{' quantifier".to_owned(),
                ));
            }
            *pos += 1;
            if let Some(m) = max
                && m < min
            {
                return Err(UrlPatternError::RegexTooComplex(
                    "quantifier max < min".to_owned(),
                ));
            }
            Ok((min, max))
        }
        _ => Ok((1, Some(1))),
    }
}

fn read_usize(chars: &[char], pos: &mut usize) -> Option<usize> {
    let start = *pos;
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    let digits: String = chars[start..*pos].iter().collect();
    digits.parse::<usize>().ok()
}

pub(super) fn regex_matches_full(expr: &RegexExpr, input: &[char], steps: &mut usize) -> bool {
    let ends = regex_expr_ends(expr, input, 0, steps);
    ends.contains(&input.len())
}

fn regex_expr_ends(
    expr: &RegexExpr,
    input: &[char],
    start: usize,
    steps: &mut usize,
) -> Vec<usize> {
    let mut out = Vec::new();
    for branch in &expr.branches {
        let mut branch_ends = regex_seq_ends(branch, 0, input, start, steps);
        for e in branch_ends.drain(..) {
            if !out.contains(&e) {
                out.push(e);
            }
        }
    }
    out
}

fn regex_seq_ends(
    seq: &[RegexItem],
    idx: usize,
    input: &[char],
    pos: usize,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > MAX_MATCH_STEPS {
        return Vec::new();
    }
    let Some(item) = seq.get(idx) else {
        return vec![pos];
    };
    let mut states = vec![pos];
    let mut out = Vec::new();
    let mut count = 0usize;
    loop {
        if count >= item.min {
            for &st in &states {
                for e in regex_seq_ends(seq, idx + 1, input, st, steps) {
                    if !out.contains(&e) {
                        out.push(e);
                    }
                }
            }
        }
        if item.max.is_some_and(|m| count >= m) {
            break;
        }
        let mut next = Vec::new();
        for st in states {
            for e in regex_atom_ends(&item.atom, input, st, steps) {
                if (e > st || count < item.min) && !next.contains(&e) {
                    next.push(e);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        states = next;
        count += 1;
    }
    out
}

fn regex_atom_ends(atom: &RegexAtom, input: &[char], pos: usize, steps: &mut usize) -> Vec<usize> {
    match atom {
        RegexAtom::Any => {
            if pos < input.len() {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        RegexAtom::Literal(ch) => {
            if input.get(pos) == Some(ch) {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        RegexAtom::Class { negated, items } => {
            let Some(&ch) = input.get(pos) else {
                return Vec::new();
            };
            let matched = items.iter().any(|item| match item {
                ClassItem::Single(c) => *c == ch,
                ClassItem::Range(a, b) => ch >= *a && ch <= *b,
                ClassItem::Digit => ch.is_ascii_digit(),
                ClassItem::Word => ch.is_ascii_alphanumeric() || ch == '_',
                ClassItem::Space => ch.is_whitespace(),
            });
            if matched != *negated {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        RegexAtom::Group(expr) => regex_expr_ends(expr, input, pos, steps),
    }
}
