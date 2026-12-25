//! Lightweight lexer extracting static ES module `import` / `export ... from` specifiers.

/// Extract deduplicated static module specifiers from JavaScript module `source`.
///
/// Recognizes `import ... from "spec"`, side-effect `import "spec"`, and
/// re-export `export ... from "spec"` while ignoring comments and string contents.
#[must_use]
pub(crate) fn parse_static_module_imports(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    let mut expect_from_or_spec = false;
    let mut expect_spec_after_from = false;
    let mut can_start_regex = true;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i);
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
            continue;
        }
        // Regex literal `/pattern/flags` in expression position or division operator
        if b == b'/' {
            if can_start_regex {
                i = skip_regex_literal(bytes, i);
                can_start_regex = false;
            } else {
                i += 1;
                can_start_regex = true;
            }
            continue;
        }
        // String literal `'...'` or `"..."`
        if b == b'\'' || b == b'"' {
            let (lit, next) = read_string_literal(bytes, i);
            i = next;
            if (expect_spec_after_from || expect_from_or_spec)
                && !lit.is_empty()
                && !out.contains(&lit)
            {
                out.push(lit);
            }
            expect_from_or_spec = false;
            expect_spec_after_from = false;
            can_start_regex = false;
            continue;
        }
        // Template literal `` `...` ``
        if b == b'`' {
            i = skip_template_literal(bytes, i);
            expect_from_or_spec = false;
            expect_spec_after_from = false;
            can_start_regex = false;
            continue;
        }
        // Semicolon resets statement-level expectation
        if b == b';' {
            expect_from_or_spec = false;
            expect_spec_after_from = false;
            can_start_regex = true;
            i += 1;
            continue;
        }
        // Identifier / keyword
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_part(bytes[i]) {
                i += 1;
            }
            let word = &source[start..i];
            if word == "import" {
                let next = skip_ws(bytes, i);
                // Skip dynamic `import(...)` and `import.meta`
                if bytes.get(next) != Some(&b'(') && bytes.get(next) != Some(&b'.') {
                    expect_from_or_spec = true;
                    expect_spec_after_from = false;
                }
            } else if word == "export" {
                expect_from_or_spec = true;
                expect_spec_after_from = false;
            } else if word == "from" && expect_from_or_spec {
                expect_spec_after_from = true;
                expect_from_or_spec = false;
            } else if expect_spec_after_from {
                expect_spec_after_from = false;
            }
            can_start_regex = is_regex_preceding_keyword(&bytes[start..i]);
            continue;
        }
        if b.is_ascii_digit() {
            can_start_regex = false;
            i += 1;
            continue;
        }
        // Punctuation inside import/export clauses (`{`, `}`, `*`, `,`, `as`, etc.)
        if !matches!(b, b'{' | b'}' | b'*' | b',') && expect_spec_after_from {
            expect_spec_after_from = false;
        }
        can_start_regex = !matches!(b, b')' | b']' | b'}');
        i += 1;
    }
    out
}

/// Extract deduplicated string-literal specifiers from dynamic `import("...")` expressions.
#[must_use]
pub(crate) fn parse_dynamic_module_imports(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    let mut can_start_regex = true;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i);
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
            continue;
        }
        if b == b'/' {
            if can_start_regex {
                i = skip_regex_literal(bytes, i);
                can_start_regex = false;
            } else {
                i += 1;
                can_start_regex = true;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            let (_, next) = read_string_literal(bytes, i);
            i = next;
            can_start_regex = false;
            continue;
        }
        if b == b'`' {
            i = skip_template_literal(bytes, i);
            can_start_regex = false;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_part(bytes[i]) {
                i += 1;
            }
            if &source[start..i] == "import" {
                let open = skip_ws_and_comments(bytes, i);
                if bytes.get(open) == Some(&b'(') {
                    let arg = skip_ws_and_comments(bytes, open + 1);
                    let parsed = match bytes.get(arg) {
                        Some(b'\'' | b'"') => Some(read_string_literal(bytes, arg)),
                        Some(b'`') => read_no_sub_template_literal(bytes, arg),
                        _ => None,
                    };
                    if let Some((lit, after)) = parsed {
                        let close = skip_ws_and_comments(bytes, after);
                        if matches!(bytes.get(close), Some(b')' | b','))
                            && !lit.is_empty()
                            && !out.contains(&lit)
                        {
                            out.push(lit);
                        }
                        i = after;
                    } else if bytes.get(arg) == Some(&b'`') {
                        i = skip_template_literal(bytes, arg);
                    }
                }
            }
            can_start_regex = is_regex_preceding_keyword(&bytes[start..i]);
            continue;
        }
        if b.is_ascii_digit() {
            can_start_regex = false;
            i += 1;
            continue;
        }
        can_start_regex = !matches!(b, b')' | b']' | b'}');
        i += 1;
    }
    out
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_regex_preceding_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"return"
            | b"throw"
            | b"case"
            | b"delete"
            | b"void"
            | b"typeof"
            | b"yield"
            | b"await"
            | b"in"
            | b"instanceof"
            | b"new"
            | b"of"
            | b"else"
            | b"do"
            | b"export"
            | b"default"
    )
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i);
            continue;
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
            continue;
        }
        return i;
    }
}

fn skip_line_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
        i += 1;
    }
    (i + 2).min(bytes.len())
}

fn skip_regex_literal(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut in_class = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'[' {
            in_class = true;
            i += 1;
            continue;
        }
        if b == b']' {
            in_class = false;
            i += 1;
            continue;
        }
        if b == b'\n' || b == b'\r' {
            return start + 1;
        }
        if b == b'/' && !in_class {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            return i;
        }
        i += 1;
    }
    i
}

fn read_string_literal(bytes: &[u8], start: usize) -> (String, usize) {
    let quote = bytes[start];
    let mut i = start + 1;
    let mut value = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            value.push(bytes[i + 1]);
            i += 2;
            continue;
        }
        if b == quote {
            return (String::from_utf8_lossy(&value).into_owned(), i + 1);
        }
        if b == b'\n' || b == b'\r' {
            return (String::from_utf8_lossy(&value).into_owned(), i);
        }
        value.push(b);
        i += 1;
    }
    (String::from_utf8_lossy(&value).into_owned(), i)
}

fn read_no_sub_template_literal(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let mut i = start + 1;
    let mut value = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            value.push(bytes[i + 1]);
            i += 2;
            continue;
        }
        if b == b'$' && bytes.get(i + 1) == Some(&b'{') {
            return None;
        }
        if b == b'`' {
            return Some((String::from_utf8_lossy(&value).into_owned(), i + 1));
        }
        value.push(b);
        i += 1;
    }
    None
}

fn skip_template_literal(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'`' {
            return i + 1;
        }
        if b == b'$' && bytes.get(i + 1) == Some(&b'{') {
            i = skip_template_expr(bytes, i + 2);
            continue;
        }
        i += 1;
    }
    i
}

fn skip_template_expr(bytes: &[u8], mut i: usize) -> usize {
    let mut brace_depth = 1usize;
    let mut can_start_regex = true;
    while i < bytes.len() && brace_depth > 0 {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i);
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
            continue;
        }
        if b == b'/' {
            if can_start_regex {
                i = skip_regex_literal(bytes, i);
                can_start_regex = false;
            } else {
                i += 1;
                can_start_regex = true;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            let (_, next) = read_string_literal(bytes, i);
            i = next;
            can_start_regex = false;
            continue;
        }
        if b == b'`' {
            i = skip_template_literal(bytes, i);
            can_start_regex = false;
            continue;
        }
        if b == b'{' {
            brace_depth += 1;
            can_start_regex = true;
            i += 1;
            continue;
        }
        if b == b'}' {
            brace_depth -= 1;
            can_start_regex = false;
            i += 1;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_part(bytes[i]) {
                i += 1;
            }
            can_start_regex = is_regex_preceding_keyword(&bytes[start..i]);
            continue;
        }
        if b.is_ascii_digit() {
            can_start_regex = false;
            i += 1;
            continue;
        }
        can_start_regex = !matches!(b, b')' | b']');
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::{parse_dynamic_module_imports, parse_static_module_imports};

    #[test]
    fn extracts_static_imports_and_reexports_ignoring_comments_and_strings() {
        let src = r#"
            // import ignored from "./commented.js";
            /* import alsoIgnored from "./block.js"; */
            import foo from "./foo.js";
            import { a, b as c } from '/bar.js';
            import * as ns from "../baz.js";
            import "./side-effect.js";
            export { x } from "./reexport.js";
            export * from "./all.js";
            const msg = "import fake from './nope.js'";
            const dyn = () => import("./dynamic.js");
            const url = import.meta.url;
            import foo2 from "./foo.js";
        "#;
        assert_eq!(
            parse_static_module_imports(src),
            vec![
                "./foo.js",
                "/bar.js",
                "../baz.js",
                "./side-effect.js",
                "./reexport.js",
                "./all.js",
            ]
        );
    }

    #[test]
    fn extracts_dynamic_import_string_literals_only() {
        let src = r#"
            // import("./commented.js")
            const s = "import('./in-string.js')";
            const a = import('three');
            const b = import(  "three/addons/controls/OrbitControls.js" , { with: {} } );
            const c = import(dynamicVar);
            const d = import('three');
        "#;
        assert_eq!(
            parse_dynamic_module_imports(src),
            vec!["three", "three/addons/controls/OrbitControls.js"]
        );
    }

    #[test]
    fn extracts_single_quoted_dynamic_import_with_comment() {
        let src = r#"
            const a = () => import(/* webpackChunkName: "chunk" */ './chunk-B42_2Dpx.js');
            const b = () => import('./chunk-other.js' /* note */);
        "#;
        assert_eq!(
            parse_dynamic_module_imports(src),
            vec!["./chunk-B42_2Dpx.js", "./chunk-other.js"]
        );
    }

    #[test]
    fn skips_regex_literals_without_false_positives() {
        let src = r#"
            const re = /import fake from ".\/re.js"; import(".\/dyn-re.js")/gi;
            const withClass = /[/'"]import fake2 from ".\/cls.js"/;
            const ratio = a / b;
            import real from "./real.js";
            const d = import("./real-dyn.js");
        "#;
        assert_eq!(parse_static_module_imports(src), vec!["./real.js"]);
        assert_eq!(parse_dynamic_module_imports(src), vec!["./real-dyn.js"]);
    }

    #[test]
    fn skips_nested_template_literals_accurately() {
        let src = r#"
            const t = `outer ${obj ? { a: `inner ${1 + 2} import fake from "./inner.js"` }.a : "x"} import fake2 from "./outer.js"`;
            const t2 = `prefix ${import("./inside-tpl.js")} suffix`;
            import real from "./after-tpl.js";
            const d = import("./after-dyn.js");
        "#;
        assert_eq!(parse_static_module_imports(src), vec!["./after-tpl.js"]);
        assert_eq!(parse_dynamic_module_imports(src), vec!["./after-dyn.js"]);
    }

    #[test]
    fn extracts_no_substitution_template_literal_dynamic_imports() {
        let src = r#"
            const a = () => import(`./route-CTntyAlj.js`);
            const b = () => import(/* @vite-ignore */ `./chunk-2.js`, { with: {} });
            const c = () => import(`./dynamic-${name}.js`);
            const d = () => import(`./route-CTntyAlj.js`);
            const e = () => import(`./after-${`nested`}.js`);
            const f = () => import(`./tail.js`);
        "#;
        assert_eq!(
            parse_dynamic_module_imports(src),
            vec!["./route-CTntyAlj.js", "./chunk-2.js", "./tail.js"]
        );
    }
}
