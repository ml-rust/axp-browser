//! Character-level UAX #9 BiDi classification helpers for [`super::text_bidi`].

use super::text_bidi::BidiClass;
use crate::text_shaping::{ScriptKind, is_combining_mark};

/// Classify a Unicode scalar value into its UAX #9 BiDi class.
pub(crate) fn classify_bidi(ch: char, script: ScriptKind) -> BidiClass {
    if let Some(ctrl) = classify_explicit_control(ch) {
        return ctrl;
    }
    if is_format_or_bn(ch) {
        return BidiClass::Bn;
    }
    if is_combining_mark(ch) {
        return BidiClass::Nsm;
    }
    if let Some(sep_or_num) = classify_separator_or_numeric(ch) {
        return sep_or_num;
    }
    match script {
        ScriptKind::Arabic => BidiClass::Al,
        ScriptKind::Hebrew => BidiClass::R,
        ScriptKind::Latin | ScriptKind::Devanagari => BidiClass::L,
        ScriptKind::Cjk => {
            if is_cjk_neutral_punct(ch) {
                BidiClass::On
            } else {
                BidiClass::L
            }
        }
        ScriptKind::Emoji | ScriptKind::Common => BidiClass::On,
    }
}

fn classify_explicit_control(ch: char) -> Option<BidiClass> {
    match ch {
        '\u{202A}' => Some(BidiClass::Lre),
        '\u{202B}' => Some(BidiClass::Rle),
        '\u{202C}' => Some(BidiClass::Pdf),
        '\u{202D}' => Some(BidiClass::Lro),
        '\u{202E}' => Some(BidiClass::Rlo),
        '\u{2066}' => Some(BidiClass::Lri),
        '\u{2067}' => Some(BidiClass::Rli),
        '\u{2068}' => Some(BidiClass::Fsi),
        '\u{2069}' => Some(BidiClass::Pdi),
        _ => None,
    }
}

fn is_format_or_bn(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}'
    )
}

fn is_cjk_neutral_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}' | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}' | '\u{FF5B}'..='\u{FF65}'
    )
}

fn classify_separator_or_numeric(ch: char) -> Option<BidiClass> {
    match ch {
        '\n' | '\r' | '\u{001C}'..='\u{001E}' | '\u{0085}' | '\u{2029}' => Some(BidiClass::B),
        '\t' | '\u{000B}' | '\u{001F}' => Some(BidiClass::S),
        ' '
        | '\u{000C}'
        | '\u{1680}'
        | '\u{2000}'..='\u{200A}'
        | '\u{2028}'
        | '\u{205F}'
        | '\u{3000}' => Some(BidiClass::Ws),
        '0'..='9' | '\u{06F0}'..='\u{06F9}' => Some(BidiClass::En),
        '\u{0660}'..='\u{0669}'
        | '\u{0600}'..='\u{0605}'
        | '\u{06DD}'
        | '\u{070F}'
        | '\u{08E2}' => Some(BidiClass::An),
        '+' | '-' | '\u{207A}' | '\u{207B}' | '\u{208A}' | '\u{208B}' | '\u{2212}' => {
            Some(BidiClass::Es)
        }
        '#'
        | '$'
        | '%'
        | '\u{00A2}'..='\u{00A5}'
        | '\u{00B0}'
        | '\u{00B1}'
        | '\u{0609}'..='\u{060A}'
        | '\u{066A}'
        | '\u{2030}'..='\u{2034}'
        | '\u{20A0}'..='\u{20CF}'
        | '\u{212E}'
        | '\u{2213}' => Some(BidiClass::Et),
        ',' | '.' | '/' | ':' | '\u{00A0}' | '\u{060C}' | '\u{202F}' | '\u{2044}' | '\u{FE50}'
        | '\u{FE52}' | '\u{FE55}' => Some(BidiClass::Cs),
        _ => None,
    }
}

pub(crate) fn is_bidi_control(cls: BidiClass) -> bool {
    use BidiClass::{Fsi, Lre, Lri, Lro, Pdf, Pdi, Rle, Rli, Rlo};
    matches!(cls, Lre | Rle | Lro | Rlo | Pdf | Lri | Rli | Fsi | Pdi)
}

pub(crate) fn is_isolate_initiator(cls: BidiClass) -> bool {
    matches!(cls, BidiClass::Lri | BidiClass::Rli | BidiClass::Fsi)
}
