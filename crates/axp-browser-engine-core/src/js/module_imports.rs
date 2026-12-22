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

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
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
            continue;
        }
        // Template literal `` `...` ``
        if b == b'`' {
            i = skip_template_literal(bytes, i);
            expect_from_or_spec = false;
            expect_spec_after_from = false;
            continue;
        }
        // Semicolon resets statement-level expectation
        if b == b';' {
            expect_from_or_spec = false;
            expect_spec_after_from = false;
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
            continue;
        }
        // Punctuation inside import/export clauses (`{`, `}`, `*`, `,`, `as`, etc.)
        if !matches!(b, b'{' | b'}' | b'*' | b',') && expect_spec_after_from {
            expect_spec_after_from = false;
        }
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

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' || b == b'"' {
            let (_, next) = read_string_literal(bytes, i);
            i = next;
            continue;
        }
        if b == b'`' {
            i = skip_template_literal(bytes, i);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_part(bytes[i]) {
                i += 1;
            }
            if &source[start..i] == "import" {
                let open = skip_ws(bytes, i);
                if bytes.get(open) == Some(&b'(') {
                    let arg = skip_ws(bytes, open + 1);
                    if matches!(bytes.get(arg), Some(b'\'' | b'"')) {
                        let (lit, after) = read_string_literal(bytes, arg);
                        let close = skip_ws(bytes, after);
                        if matches!(bytes.get(close), Some(b')' | b','))
                            && !lit.is_empty()
                            && !out.contains(&lit)
                        {
                            out.push(lit);
                        }
                        i = after;
                    }
                }
            }
            continue;
        }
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

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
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
        value.push(b);
        i += 1;
    }
    (String::from_utf8_lossy(&value).into_owned(), i)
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
}
