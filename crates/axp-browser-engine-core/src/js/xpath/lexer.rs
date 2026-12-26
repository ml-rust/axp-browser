//! Tokenizer for XPath 1.0 expressions.

use super::ast::XPathError;

/// Lexical token emitted by the XPath 1.0 lexer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    Slash,
    DoubleSlash,
    Pipe,
    Plus,
    Minus,
    Star,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    At,
    Dot,
    DoubleDot,
    DoubleColon,
    Comma,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Str(String),
    Number(f64),
    Name(String),
    VarRef(String),
}

fn is_name_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || (!ch.is_ascii() && ch.is_alphabetic())
}

fn is_name_char(ch: char) -> bool {
    is_name_start(ch) || ch.is_ascii_digit() || ch == '-' || ch == '.'
}

fn read_string(chars: &[char], idx: &mut usize, quote: char) -> Result<Token, XPathError> {
    let start = *idx;
    while *idx < chars.len() && chars[*idx] != quote {
        *idx += 1;
    }
    if *idx >= chars.len() {
        return Err(XPathError::syntax("unterminated string literal in XPath"));
    }
    let s: String = chars[start..*idx].iter().collect();
    *idx += 1;
    Ok(Token::Str(s))
}

fn read_number(chars: &[char], idx: &mut usize) -> Result<Token, XPathError> {
    let start = *idx;
    let mut seen_dot = false;
    while *idx < chars.len() {
        let ch = chars[*idx];
        if ch.is_ascii_digit() {
            *idx += 1;
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            *idx += 1;
        } else {
            break;
        }
    }
    let s: String = chars[start..*idx].iter().collect();
    let num = s
        .parse::<f64>()
        .map_err(|_| XPathError::syntax(format!("invalid number literal '{s}'")))?;
    Ok(Token::Number(num))
}

fn read_name(chars: &[char], idx: &mut usize) -> String {
    let start = *idx;
    while *idx < chars.len() && is_name_char(chars[*idx]) {
        *idx += 1;
    }
    // Consume optional `:local` or `:*` for QName / prefix wildcard.
    if *idx + 1 < chars.len() && chars[*idx] == ':' && chars[*idx + 1] != ':' {
        let next = chars[*idx + 1];
        if is_name_start(next) || next == '*' {
            *idx += 1;
            if next == '*' {
                *idx += 1;
            } else {
                while *idx < chars.len() && is_name_char(chars[*idx]) {
                    *idx += 1;
                }
            }
        }
    }
    chars[start..*idx].iter().collect()
}

fn read_two_char_op(chars: &[char], idx: &mut usize) -> Option<Token> {
    let ch = chars[*idx];
    let next = chars.get(*idx + 1).copied();
    let tok = match (ch, next) {
        ('/', Some('/')) => Token::DoubleSlash,
        ('.', Some('.')) => Token::DoubleDot,
        (':', Some(':')) => Token::DoubleColon,
        ('!', Some('=')) => Token::Neq,
        ('<', Some('=')) => Token::Lte,
        ('>', Some('=')) => Token::Gte,
        _ => return None,
    };
    *idx += 2;
    Some(tok)
}

fn read_single_char_op(ch: char) -> Option<Token> {
    match ch {
        '/' => Some(Token::Slash),
        '|' => Some(Token::Pipe),
        '+' => Some(Token::Plus),
        '-' => Some(Token::Minus),
        '*' => Some(Token::Star),
        '=' => Some(Token::Eq),
        '<' => Some(Token::Lt),
        '>' => Some(Token::Gt),
        '@' => Some(Token::At),
        '.' => Some(Token::Dot),
        ',' => Some(Token::Comma),
        '(' => Some(Token::LParen),
        ')' => Some(Token::RParen),
        '[' => Some(Token::LBracket),
        ']' => Some(Token::RBracket),
        _ => None,
    }
}

/// Tokenize an XPath 1.0 expression string into a vector of [`Token`]s.
pub(crate) fn tokenize(input: &str) -> Result<Vec<Token>, XPathError> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if ch.is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            idx += 1;
            tokens.push(read_string(&chars, &mut idx, ch)?);
            continue;
        }
        if ch.is_ascii_digit()
            || (ch == '.' && chars.get(idx + 1).is_some_and(char::is_ascii_digit))
        {
            tokens.push(read_number(&chars, &mut idx)?);
            continue;
        }
        if ch == '$' {
            idx += 1;
            if idx >= chars.len() || !is_name_start(chars[idx]) {
                return Err(XPathError::syntax("expected variable name after '$'"));
            }
            tokens.push(Token::VarRef(read_name(&chars, &mut idx)));
            continue;
        }
        if let Some(tok) = read_two_char_op(&chars, &mut idx) {
            tokens.push(tok);
            continue;
        }
        if let Some(tok) = read_single_char_op(ch) {
            idx += 1;
            tokens.push(tok);
            continue;
        }
        if is_name_start(ch) {
            tokens.push(Token::Name(read_name(&chars, &mut idx)));
            continue;
        }
        return Err(XPathError::syntax(format!(
            "unexpected character '{ch}' in XPath expression"
        )));
    }
    Ok(tokens)
}
