//! Child `<iframe>` `src` resets, `blob:` loading, and top-level declaration scanning.

use ecmar::{EcmaResult, Vm};

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::with_bridge;
use crate::js::iframe::{child_window_store_mut, ensure_child_frame_doc};
use crate::js::iframe_lifecycle::{
    ChildScriptEntry, collect_child_scripts, dispatch_iframe_lifecycle_and_load,
    eval_child_script_in_context, report_child_script_error, resolve_child_script_src,
};

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn skip_ws_and_comments(bytes: &[u8], i: &mut usize) {
    while let Some(&b) = bytes.get(*i) {
        if b.is_ascii_whitespace() {
            *i += 1;
        } else if b == b'/' && bytes.get(*i + 1) == Some(&b'/') {
            *i = bytes[*i + 2..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(bytes.len(), |p| *i + 2 + p);
        } else if b == b'/' && bytes.get(*i + 1) == Some(&b'*') {
            let end = bytes[*i + 2..].windows(2).position(|w| w == b"*/");
            *i = end.map_or(bytes.len(), |p| *i + 4 + p);
        } else {
            break;
        }
    }
}

fn read_ident(bytes: &[u8], i: &mut usize) -> Option<String> {
    if !bytes.get(*i).is_some_and(|&b| is_ident_start(b)) {
        return None;
    }
    let start = *i;
    *i += 1;
    while bytes.get(*i).is_some_and(|&b| is_ident_cont(b)) {
        *i += 1;
    }
    std::str::from_utf8(&bytes[start..*i])
        .ok()
        .map(str::to_owned)
}

/// Extract top-level `var`, `let`, `const`, `function`, and `class` declaration names from JS source.
pub(crate) fn extract_top_level_decls(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut brace, mut paren, mut bracket) = (0usize, 0usize, 0usize, 0usize);
    while i < bytes.len() {
        skip_ws_and_comments(bytes, &mut i);
        let Some(&b) = bytes.get(i) else { break };
        if matches!(b, b'\'' | b'"' | b'`') {
            i += 1;
            while bytes.get(i).is_some_and(|&c| c != b) {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(bytes.len());
            continue;
        }
        match b {
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            _ if is_ident_start(b) => {
                if let Some(word) = read_ident(bytes, &mut i) {
                    if brace == 0
                        && paren == 0
                        && bracket == 0
                        && matches!(
                            word.as_str(),
                            "var" | "let" | "const" | "function" | "class"
                        )
                    {
                        skip_ws_and_comments(bytes, &mut i);
                        if word == "function" && bytes.get(i) == Some(&b'*') {
                            i += 1;
                            skip_ws_and_comments(bytes, &mut i);
                        }
                        if let Some(name) = read_ident(bytes, &mut i)
                            && !out.contains(&name)
                        {
                            out.push(name);
                        }
                    }
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Load and execute a `blob:` HTML document inside child iframe `(doc_id, generation)`.
pub(crate) fn load_blob_iframe_src(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    url: &str,
    max_bytes: usize,
) -> EcmaResult<()> {
    let Some((bytes, _mime)) = crate::js::blob::lookup_blob(vm, url) else {
        return Ok(());
    };
    if bytes.len() > max_bytes {
        return Ok(());
    }
    let Ok(html) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    let parsed = parse_html_chunked(html);
    let scripts = collect_child_scripts(&parsed);
    replace_child_frame_dom(vm, doc_id, Some(generation), url, parsed, true)?;
    for entry in scripts {
        let code = match entry {
            ChildScriptEntry::Inline(src) => Some(src),
            ChildScriptEntry::External(src) => resolve_child_script_src(vm, &src, max_bytes),
        };
        if let Some(src) = code
            && !src.trim().is_empty()
            && let Err(err) = eval_child_script_in_context(vm, doc_id, generation, &src)
        {
            report_child_script_error(vm, doc_id, generation, &err.to_string());
        }
    }
    with_bridge(vm, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id) {
            child.loaded = true;
        }
    })?;
    dispatch_iframe_lifecycle_and_load(vm, doc_id, generation)
}

fn replace_child_frame_dom(
    vm: &mut Vm,
    doc_id: u32,
    ensure_gen: Option<u32>,
    url: &str,
    dom: SlabDom,
    mutated: bool,
) -> EcmaResult<usize> {
    crate::js::iframe_globals::cleanup_child_frame_state(vm, doc_id);
    with_bridge(vm, |st| {
        st.dom_indices.remove(&Some(doc_id));
        if let Some(g) = ensure_gen {
            let _ = ensure_child_frame_doc(st, doc_id, g);
        }
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            child.loaded = false;
            child.url = url.to_owned();
            child.write_buf.clear();
            if st.active_doc == Some(doc_id) {
                st.dom = dom;
            } else {
                child.dom = dom;
            }
            if mutated {
                st.dom_mutated = true;
            }
        }
        st.limits.max_string_bytes
    })
}

/// Reset a child frame's DOM for a new `src` URL (and load `blob:` URLs synchronously).
pub(crate) fn reset_iframe_for_src(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    value: &str,
) -> EcmaResult<()> {
    let max_bytes = replace_child_frame_dom(vm, doc_id, None, value, SlabDom::new(), false)?;
    if let Some(store) = child_window_store_mut(vm) {
        store.executed_script_counts.remove(&(doc_id, generation));
        store.listeners.remove(&(doc_id, generation));
    }
    if value
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
    {
        load_blob_iframe_src(vm, doc_id, generation, value, max_bytes)?;
    }
    Ok(())
}
