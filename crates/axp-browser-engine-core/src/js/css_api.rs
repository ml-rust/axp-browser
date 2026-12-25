//! CSSOM `window.CSS` namespace (`CSS.supports`, `CSS.escape`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{alloc_object, arg, define_stateless_method, js_bool, js_str, set_prop};

/// Install `window.CSS` (`supports`, `escape`) on `win`.
pub(crate) fn install_css_api(vm: &mut Vm, win: Handle) -> EcmaResult<()> {
    let css_obj = alloc_object(vm)?;
    define_stateless_method(vm, css_obj, "supports", css_supports)?;
    define_stateless_method(vm, css_obj, "escape", css_escape)?;
    let val = JsValue::from_handle(css_obj);
    set_prop(vm, win, "CSS", val)?;
    vm.set_global("CSS", val);
    Ok(())
}

/// `CSS.supports(property, value)` or `CSS.supports(conditionText)`.
fn css_supports(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Ok(js_bool(false));
    }
    if args.len() >= 2 {
        let prop = vm.format_value(arg(args, 0));
        let value = vm.format_value(arg(args, 1));
        return Ok(js_bool(supports_declaration(prop.trim(), value.trim())));
    }
    let condition = vm.format_value(arg(args, 0));
    Ok(js_bool(eval_supports_condition(condition.trim())))
}

fn supports_declaration(prop: &str, value: &str) -> bool {
    if prop.is_empty() || value.is_empty() {
        return false;
    }
    if prop.starts_with("--") {
        return prop.len() > 2;
    }
    let lower = prop.to_ascii_lowercase();
    if !lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    let val_lower = value.to_ascii_lowercase();
    let trimmed = val_lower
        .strip_suffix("!important")
        .map(str::trim)
        .unwrap_or(val_lower.as_str());
    if trimmed.is_empty() || trimmed.contains(';') || trimmed.contains('{') || trimmed.contains('}')
    {
        return false;
    }
    if matches!(
        trimmed,
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) || trimmed.contains("var(")
    {
        return true;
    }
    match lower.as_str() {
        "display" => matches!(
            trimmed,
            "none"
                | "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "contents"
                | "flow-root"
                | "table"
                | "table-row"
                | "table-cell"
                | "list-item"
        ),
        "position" => matches!(
            trimmed,
            "static" | "relative" | "absolute" | "fixed" | "sticky"
        ),
        "visibility" => matches!(trimmed, "visible" | "hidden" | "collapse"),
        "overflow" | "overflow-x" | "overflow-y" => {
            matches!(trimmed, "visible" | "hidden" | "scroll" | "auto" | "clip")
        }
        "box-sizing" => matches!(trimmed, "content-box" | "border-box"),
        "pointer-events" => matches!(trimmed, "auto" | "none" | "all"),
        _ => is_known_css_property(&lower),
    }
}

fn is_known_css_property(lower: &str) -> bool {
    matches!(
        lower,
        "color"
            | "background"
            | "background-color"
            | "background-image"
            | "background-size"
            | "background-position"
            | "border"
            | "border-radius"
            | "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "width"
            | "height"
            | "min-width"
            | "max-width"
            | "min-height"
            | "max-height"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "z-index"
            | "opacity"
            | "font"
            | "font-size"
            | "font-family"
            | "font-weight"
            | "font-style"
            | "line-height"
            | "text-align"
            | "text-decoration"
            | "text-transform"
            | "white-space"
            | "flex"
            | "flex-direction"
            | "flex-wrap"
            | "flex-grow"
            | "flex-shrink"
            | "flex-basis"
            | "align-items"
            | "align-self"
            | "align-content"
            | "justify-content"
            | "justify-items"
            | "justify-self"
            | "gap"
            | "row-gap"
            | "column-gap"
            | "grid-template-columns"
            | "grid-template-rows"
            | "grid-column"
            | "grid-row"
            | "aspect-ratio"
            | "transform"
            | "transition"
            | "animation"
            | "box-shadow"
            | "cursor"
            | "user-select"
            | "appearance"
            | "object-fit"
            | "object-position"
            | "filter"
            | "backdrop-filter"
            | "clip-path"
            | "will-change"
            | "contain"
            | "content-visibility"
            | "scroll-behavior"
            | "overscroll-behavior"
            | "accent-color"
            | "color-scheme"
            | "outline"
            | "outline-offset"
            | "vertical-align"
            | "float"
            | "clear"
    )
}

fn eval_supports_condition(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(rest) = s
        .strip_prefix("not ")
        .or_else(|| s.strip_prefix("NOT "))
        .or_else(|| s.strip_prefix("not("))
    {
        let inner = if s.starts_with("not(") {
            let Some(trimmed) = rest.strip_suffix(')') else {
                return false;
            };
            trimmed
        } else {
            rest
        };
        return !eval_supports_condition(inner);
    }
    let parts = split_top_level_logical(s, " and ");
    if parts.len() > 1 {
        return parts.into_iter().all(eval_supports_condition);
    }
    let parts = split_top_level_logical(s, " or ");
    if parts.len() > 1 {
        return parts.into_iter().any(eval_supports_condition);
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|v| v.strip_suffix(')')) {
        let trimmed = inner.trim();
        if let Some((prop, val)) = trimmed.split_once(':') {
            return supports_declaration(prop.trim(), val.trim());
        }
        return eval_supports_condition(trimmed);
    }
    if let Some((prop, val)) = s.split_once(':') {
        return supports_declaration(prop.trim(), val.trim());
    }
    false
}

fn split_top_level_logical<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let lower = input.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let bytes = lower.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && bytes[i..].starts_with(kw_bytes) => {
                parts.push(&input[start..i]);
                i += kw_bytes.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

/// `CSS.escape(ident)` per CSSOM §2.1 "The `escape()` method".
fn css_escape(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = vm.format_value(arg(args, 0));
    let mut out = String::with_capacity(value.len());
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    for (idx, &ch) in chars.iter().enumerate() {
        let code = ch as u32;
        if code == 0x0000 {
            out.push('\u{FFFD}');
            continue;
        }
        if (0x0001..=0x001F).contains(&code)
            || code == 0x007F
            || (idx == 0 && ch.is_ascii_digit())
            || (idx == 1 && ch.is_ascii_digit() && chars[0] == '-')
        {
            out.push('\\');
            out.push_str(&format!("{code:x}"));
            out.push(' ');
            continue;
        }
        if idx == 0 && len == 1 && ch == '-' {
            out.push('\\');
            out.push(ch);
            continue;
        }
        if code >= 0x0080 || matches!(ch, '-' | '_') || ch.is_ascii_alphanumeric() {
            out.push(ch);
            continue;
        }
        out.push('\\');
        out.push(ch);
    }
    js_str(vm, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_supports_handles_declarations_and_conditions() {
        assert!(supports_declaration("display", "grid"));
        assert!(!supports_declaration("display", "not-a-display"));
        assert!(supports_declaration("--custom-prop", "123px"));
        assert!(eval_supports_condition(
            "(display: flex) and (position: sticky)"
        ));
        assert!(eval_supports_condition("not (display: bogus)"));
        assert!(eval_supports_condition(
            "(display: bogus) or (display: grid)"
        ));
        assert!(!eval_supports_condition("(display: bogus)"));
    }

    #[test]
    fn css_escape_matches_cssom_rules() {
        let mut vm = Vm::new(ecmar::VmConfig::default());
        let win = alloc_object(&mut vm).unwrap();
        install_css_api(&mut vm, win).unwrap();
        let cases = [
            (".foo#bar", r"\.foo\#bar"),
            ("123abc", r"\31 23abc"),
            ("-4px", r"-\34 px"),
            ("-", r"\-"),
            ("plain_id-1", "plain_id-1"),
            ("\0", "\u{FFFD}"),
        ];
        for (input, expected) in cases {
            let v = js_str(&mut vm, input).unwrap();
            let escaped = css_escape(&mut vm, JsValue::from_handle(win), &[v]).unwrap();
            assert_eq!(vm.format_value(escaped), expected);
        }
    }
}
