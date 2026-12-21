//! Component pattern compiler and bounded backtracking matcher for `URLPattern`.

use std::collections::HashMap;

use super::pattern::{UrlPatternComponentResult, UrlPatternError};
use super::regex::{RegexExpr, parse_regex, regex_matches_full};

pub(super) const MAX_MATCH_STEPS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modifier {
    One,
    Optional,
    ZeroOrMore,
    OneOrMore,
}

#[derive(Debug, Clone)]
enum GroupMatcher {
    Segment(Option<char>),
    Wildcard,
    Regex(RegexExpr),
}

#[derive(Debug, Clone)]
enum PatternToken {
    Literal(String),
    Group {
        name: String,
        prefix: Option<char>,
        matcher: GroupMatcher,
        modifier: Modifier,
    },
}

#[derive(Debug, Clone)]
pub(super) struct ComponentPattern {
    pub(super) raw: String,
    tokens: Vec<PatternToken>,
    case_insensitive: bool,
    delimiter: Option<char>,
}

impl ComponentPattern {
    pub(super) fn exec(&self, input: &str) -> Option<UrlPatternComponentResult> {
        let chars: Vec<char> = if self.case_insensitive {
            input.chars().flat_map(char::to_lowercase).collect()
        } else {
            input.chars().collect()
        };
        let mut groups = HashMap::new();
        let mut steps = 0usize;
        if match_tokens(
            &self.tokens,
            0,
            &chars,
            0,
            self.delimiter,
            &mut groups,
            &mut steps,
        ) {
            Some(UrlPatternComponentResult {
                input: input.to_owned(),
                groups,
            })
        } else {
            None
        }
    }
}

pub(super) fn compile_component(
    raw: &str,
    delimiter: Option<char>,
    case_insensitive: bool,
) -> Result<ComponentPattern, UrlPatternError> {
    let source: String = if case_insensitive {
        raw.chars().flat_map(char::to_lowercase).collect()
    } else {
        raw.to_owned()
    };
    let chars: Vec<char> = source.chars().collect();
    let mut pos = 0usize;
    let mut next_index = 0usize;
    let mut tokens = Vec::new();
    let mut literal = String::new();

    while pos < chars.len() {
        let ch = chars[pos];
        if ch == '\\' {
            pos += 1;
            let escaped = chars
                .get(pos)
                .copied()
                .ok_or_else(|| UrlPatternError::InvalidPattern("trailing backslash".to_owned()))?;
            literal.push(escaped);
            pos += 1;
            continue;
        }
        if ch == ':' || ch == '*' || ch == '(' {
            let mut prefix = None;
            if let Some(delim) = delimiter
                && literal.ends_with(delim)
            {
                literal.pop();
                prefix = Some(delim);
            }
            if !literal.is_empty() {
                tokens.push(PatternToken::Literal(std::mem::take(&mut literal)));
            }
            let token = parse_group_token(&chars, &mut pos, &mut next_index, prefix, delimiter)?;
            tokens.push(token);
            continue;
        }
        literal.push(ch);
        pos += 1;
    }
    if !literal.is_empty() {
        tokens.push(PatternToken::Literal(literal));
    }

    Ok(ComponentPattern {
        raw: raw.to_owned(),
        tokens,
        case_insensitive,
        delimiter,
    })
}

fn parse_group_token(
    chars: &[char],
    pos: &mut usize,
    next_index: &mut usize,
    prefix: Option<char>,
    delimiter: Option<char>,
) -> Result<PatternToken, UrlPatternError> {
    let ch = chars[*pos];
    if ch == '*' {
        *pos += 1;
        let name = next_index.to_string();
        *next_index += 1;
        return Ok(PatternToken::Group {
            name,
            prefix,
            matcher: GroupMatcher::Wildcard,
            modifier: Modifier::One,
        });
    }
    if ch == '(' {
        let regex_src = read_balanced_parens(chars, pos)?;
        let expr = parse_regex(&regex_src)?;
        let modifier = read_modifier(chars, pos);
        let name = next_index.to_string();
        *next_index += 1;
        return Ok(PatternToken::Group {
            name,
            prefix,
            matcher: GroupMatcher::Regex(expr),
            modifier,
        });
    }
    // Named group `:name` or `:name(regex)`.
    *pos += 1;
    let start = *pos;
    while *pos < chars.len() && (chars[*pos].is_ascii_alphanumeric() || chars[*pos] == '_') {
        *pos += 1;
    }
    if *pos == start {
        return Err(UrlPatternError::InvalidPattern(
            "empty group name after ':'".to_owned(),
        ));
    }
    let name: String = chars[start..*pos].iter().collect();
    let matcher = if chars.get(*pos) == Some(&'(') {
        let regex_src = read_balanced_parens(chars, pos)?;
        GroupMatcher::Regex(parse_regex(&regex_src)?)
    } else {
        GroupMatcher::Segment(delimiter)
    };
    let modifier = read_modifier(chars, pos);
    Ok(PatternToken::Group {
        name,
        prefix,
        matcher,
        modifier,
    })
}

fn read_balanced_parens(chars: &[char], pos: &mut usize) -> Result<String, UrlPatternError> {
    *pos += 1; // skip '('
    let start = *pos;
    let mut depth = 1usize;
    let mut escaped = false;
    while *pos < chars.len() {
        let ch = chars[*pos];
        if escaped {
            escaped = false;
            *pos += 1;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let src: String = chars[start..*pos].iter().collect();
                    *pos += 1;
                    return Ok(src);
                }
            }
            _ => {}
        }
        *pos += 1;
    }
    Err(UrlPatternError::InvalidPattern(
        "unclosed '(' in group pattern".to_owned(),
    ))
}

fn read_modifier(chars: &[char], pos: &mut usize) -> Modifier {
    let modifier = match chars.get(*pos) {
        Some('?') => Modifier::Optional,
        Some('*') => Modifier::ZeroOrMore,
        Some('+') => Modifier::OneOrMore,
        _ => return Modifier::One,
    };
    *pos += 1;
    modifier
}

fn match_tokens(
    tokens: &[PatternToken],
    tok_idx: usize,
    input: &[char],
    in_pos: usize,
    delimiter: Option<char>,
    groups: &mut HashMap<String, Option<String>>,
    steps: &mut usize,
) -> bool {
    *steps += 1;
    if *steps > MAX_MATCH_STEPS {
        return false;
    }
    let Some(token) = tokens.get(tok_idx) else {
        return in_pos == input.len();
    };
    match token {
        PatternToken::Literal(lit) => {
            let lit_chars: Vec<char> = lit.chars().collect();
            if input.get(in_pos..in_pos + lit_chars.len()) != Some(lit_chars.as_slice()) {
                return false;
            }
            match_tokens(
                tokens,
                tok_idx + 1,
                input,
                in_pos + lit_chars.len(),
                delimiter,
                groups,
                steps,
            )
        }
        PatternToken::Group {
            name,
            prefix,
            matcher,
            modifier,
        } => match modifier {
            Modifier::One => match_single_group(
                tokens, tok_idx, input, in_pos, delimiter, name, *prefix, matcher, groups, steps,
            ),
            Modifier::Optional => {
                if match_single_group(
                    tokens, tok_idx, input, in_pos, delimiter, name, *prefix, matcher, groups,
                    steps,
                ) {
                    return true;
                }
                groups.remove(name);
                let prev = groups.insert(name.clone(), None);
                if match_tokens(tokens, tok_idx + 1, input, in_pos, delimiter, groups, steps) {
                    return true;
                }
                restore_group(groups, name, prev);
                false
            }
            Modifier::ZeroOrMore | Modifier::OneOrMore => {
                let min = if *modifier == Modifier::OneOrMore {
                    1
                } else {
                    0
                };
                match_repeated_group(
                    tokens, tok_idx, input, in_pos, delimiter, name, *prefix, matcher, min, groups,
                    steps,
                )
            }
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn match_single_group(
    tokens: &[PatternToken],
    tok_idx: usize,
    input: &[char],
    in_pos: usize,
    delimiter: Option<char>,
    name: &str,
    prefix: Option<char>,
    matcher: &GroupMatcher,
    groups: &mut HashMap<String, Option<String>>,
    steps: &mut usize,
) -> bool {
    let body_start = match prefix {
        Some(p) => {
            if input.get(in_pos) != Some(&p) {
                return false;
            }
            in_pos + 1
        }
        None => in_pos,
    };
    let ends = group_candidate_ends(matcher, input, body_start, steps);
    for end in ends {
        let captured: String = input[body_start..end].iter().collect();
        let prev = groups.insert(name.to_owned(), Some(captured));
        if match_tokens(tokens, tok_idx + 1, input, end, delimiter, groups, steps) {
            return true;
        }
        restore_group(groups, name, prev);
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn match_repeated_group(
    tokens: &[PatternToken],
    tok_idx: usize,
    input: &[char],
    in_pos: usize,
    delimiter: Option<char>,
    name: &str,
    prefix: Option<char>,
    matcher: &GroupMatcher,
    min: usize,
    groups: &mut HashMap<String, Option<String>>,
    steps: &mut usize,
) -> bool {
    if min == 0 {
        let prev = groups.insert(name.to_owned(), None);
        if match_tokens(tokens, tok_idx + 1, input, in_pos, delimiter, groups, steps) {
            return true;
        }
        restore_group(groups, name, prev);
    }
    let sep = prefix.or(delimiter);
    let mut positions = Vec::new();
    let start_pos = match prefix {
        Some(p) if input.get(in_pos) == Some(&p) => in_pos + 1,
        Some(_) => return false,
        None => in_pos,
    };
    positions.push(start_pos);
    let mut cur = start_pos;
    loop {
        if *steps > MAX_MATCH_STEPS {
            break;
        }
        let ends = group_candidate_ends(matcher, input, cur, steps);
        let Some(&longest) = ends.iter().find(|&&e| e > cur) else {
            break;
        };
        for &end in ends.iter().rev() {
            if end > cur {
                positions.push(end);
            }
        }
        if sep.is_some_and(|s| input.get(longest) == Some(&s)) {
            cur = longest + 1;
        } else {
            break;
        }
    }
    for &end in positions.iter().skip(1).rev() {
        if *steps > MAX_MATCH_STEPS {
            break;
        }
        let captured: String = input[start_pos..end].iter().collect();
        let prev = groups.insert(name.to_owned(), Some(captured));
        if match_tokens(tokens, tok_idx + 1, input, end, delimiter, groups, steps) {
            return true;
        }
        restore_group(groups, name, prev);
    }
    false
}

fn restore_group(
    groups: &mut HashMap<String, Option<String>>,
    name: &str,
    prev: Option<Option<String>>,
) {
    if let Some(old) = prev {
        groups.insert(name.to_owned(), old);
    } else {
        groups.remove(name);
    }
}

fn group_candidate_ends(
    matcher: &GroupMatcher,
    input: &[char],
    start: usize,
    steps: &mut usize,
) -> Vec<usize> {
    match matcher {
        GroupMatcher::Segment(delim) => {
            let mut end = start;
            while end < input.len() && Some(input[end]) != *delim {
                end += 1;
            }
            if end == start {
                Vec::new()
            } else {
                (start + 1..=end).rev().collect()
            }
        }
        GroupMatcher::Wildcard => (start..=input.len()).rev().collect(),
        GroupMatcher::Regex(expr) => {
            let mut ends = Vec::new();
            for end in (start..=input.len()).rev() {
                if *steps > MAX_MATCH_STEPS {
                    break;
                }
                if regex_matches_full(expr, &input[start..end], steps) {
                    ends.push(end);
                }
            }
            ends
        }
    }
}
