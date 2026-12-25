//! Child `<iframe>` `location` construction, `src` resets, `blob:` loading, and
//! top-level declaration scanning.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, get_this_data, install_host_data_object, js_str,
    type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{ChildWindowHandle, child_window_store_mut, ensure_child_frame_doc};
use crate::js::iframe_lifecycle::{
    ChildScriptEntry, collect_child_scripts, dispatch_iframe_lifecycle_and_load,
    eval_child_script_in_context, report_child_script_error, resolve_child_script_src,
};
use crate::js::location::{
    compute_next_hash, compute_next_href, compute_next_search, is_hash_only_change,
    validate_script_navigation_url,
};

/// Build a child iframe's `location` JS object bound to `(doc_id, iframe_slot, generation)`.
pub(crate) fn build_child_location(
    vm: &mut Vm,
    doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    parent_doc_id: Option<u32>,
) -> EcmaResult<Handle> {
    let loc = install_host_data_object(
        vm,
        vm.object_proto(),
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
            location: None,
        },
    )?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(loc));
    let res = attach_child_location_accessors(vm, loc);
    restore_gc_roots(vm, mark);
    res.map(|()| loc)
}

fn attach_child_location_accessors(vm: &mut Vm, loc: Handle) -> EcmaResult<()> {
    type UrlPartFn = fn(Url) -> String;
    let ro: [(&str, UrlPartFn); 5] = [
        ("protocol", |p| format!("{}:", p.scheme())),
        ("host", |p| {
            p.host_str().map_or_else(String::new, |h| {
                p.port()
                    .map_or_else(|| h.to_owned(), |pt| format!("{h}:{pt}"))
            })
        }),
        ("hostname", |p| p.host_str().unwrap_or_default().to_owned()),
        ("port", |p| {
            p.port().map_or_else(String::new, |v| v.to_string())
        }),
        ("pathname", |p| p.path().to_owned()),
    ];
    for (name, extract) in ro {
        define_accessor(
            vm,
            loc,
            name,
            Some(Box::new(move |vm, t, _| child_loc_part(vm, t, extract))),
            None,
        )?;
    }
    define_accessor(
        vm,
        loc,
        "origin",
        Some(Box::new(|vm, t, _| {
            let h = require_same_origin_child_loc(vm, t, "location.origin")?;
            let origin = with_bridge(vm, |st| st.document_origin_for(Some(h.doc_id)))?;
            js_str(vm, &origin)
        })),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(child_loc_href)),
        Some(Box::new(child_loc_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(|vm, t, _| {
            child_loc_part(vm, t, |p| {
                p.query()
                    .filter(|q| !q.is_empty())
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default()
            })
        })),
        Some(Box::new(|vm, t, a| {
            let _ = require_same_origin_child_loc(vm, t, "location.search")?;
            let cur = read_child_loc_url(vm, t);
            let next = compute_next_search(&cur, &arg_str(vm, a, 0));
            if let Some(valid) = validate_script_navigation_url(&cur, &next) {
                crate::js::iframe::navigate_child_iframe(vm, t, &valid)?;
            }
            Ok(JsValue::undefined())
        })),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(child_loc_get_hash)),
        Some(Box::new(child_loc_set_hash)),
    )?;
    define_method(vm, loc, "toString", Box::new(child_loc_href))?;
    define_method(vm, loc, "assign", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "replace", Box::new(child_loc_set_href))?;
    define_method(
        vm,
        loc,
        "reload",
        Box::new(|_, _, _| Ok(JsValue::undefined())),
    )?;
    Ok(())
}

fn child_loc_get_hash(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, t, |p| {
        p.fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default()
    })
}

fn child_loc_set_hash(vm: &mut Vm, t: JsValue, a: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_loc(vm, t, "location.hash")?;
    let old_url = read_child_loc_url(vm, t);
    let next_url = compute_next_hash(&old_url, &arg_str(vm, a, 0));
    write_child_loc_url(vm, t, next_url.clone());
    if old_url != next_url
        && let Ok(ev) = crate::js::ecmar_rt::alloc_object(vm)
        && let Ok(ev_type) = js_str(vm, "hashchange")
        && let Ok(old_v) = js_str(vm, &old_url)
        && let Ok(new_v) = js_str(vm, &next_url)
    {
        let _ = crate::js::ecmar_rt::define_readonly_prop(vm, ev, "type", ev_type);
        let _ = crate::js::ecmar_rt::define_readonly_prop(vm, ev, "oldURL", old_v);
        let _ = crate::js::ecmar_rt::define_readonly_prop(vm, ev, "newURL", new_v);
        let _ = crate::js::iframe_lifecycle::dispatch_window_event_for_doc(
            vm,
            Some(h.doc_id),
            "hashchange",
            JsValue::from_handle(ev),
        );
    }
    Ok(JsValue::undefined())
}

fn read_child_loc_url(vm: &Vm, this: JsValue) -> String {
    get_this_data::<ChildWindowHandle>(vm, this)
        .and_then(|h| {
            with_bridge(vm, |st| {
                let cur = st.child_frames.get(&h.doc_id).map(|c| c.url.clone());
                match cur {
                    Some(u) if !u.is_empty() && u != "about:blank" => Some(u),
                    _ => st.base_url.clone(),
                }
            })
            .ok()
            .flatten()
        })
        .unwrap_or_else(|| "about:blank".to_owned())
}

fn write_child_loc_url(vm: &Vm, this: JsValue, next: String) {
    if let Some(id) = get_this_data::<ChildWindowHandle>(vm, this).map(|h| h.doc_id) {
        let _ = with_bridge(vm, |st| {
            if let Some(frame) = st.child_frames.get_mut(&id) {
                frame.url = next;
            }
        });
    }
}

fn require_same_origin_child_loc(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<ChildWindowHandle> {
    if let Some(target_doc_id) = crate::js::cross_origin::is_cross_origin_location_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc_id,
            prop,
        ));
    }
    let Some(h) = get_this_data::<ChildWindowHandle>(vm, this).copied() else {
        return Err(type_error("Illegal invocation"));
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, Some(h.doc_id)) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            Some(h.doc_id),
            prop,
        ));
    }
    Ok(h)
}

fn child_loc_part(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(Url) -> String,
) -> EcmaResult<JsValue> {
    let _ = require_same_origin_child_loc(vm, this, "location")?;
    let u = read_child_loc_url(vm, this);
    let part = Url::parse(&u).map_or_else(|_| String::new(), f);
    js_str(vm, &part)
}

fn child_loc_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_same_origin_child_loc(vm, this, "location.href")?;
    let u = read_child_loc_url(vm, this);
    let s = Url::parse(&u).map_or(u, |p| p.to_string());
    js_str(vm, &s)
}

pub(crate) fn child_loc_set_href(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(target_doc_id) = crate::js::cross_origin::is_cross_origin_location_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc_id,
            "location.href",
        ));
    }
    let raw = arg_str(vm, args, 0);
    let current = read_child_loc_url(vm, this);
    let next = compute_next_href(&current, raw.clone());
    if is_hash_only_change(&current, &next) {
        write_child_loc_url(vm, this, next);
    } else if let Some(valid) = validate_script_navigation_url(&current, &raw) {
        crate::js::iframe::navigate_child_iframe(vm, this, &valid)?;
    }
    Ok(JsValue::undefined())
}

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
    let (mut in_var_decl, mut expect_var_ident) = (false, false);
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
        let at_top = brace == 0 && paren == 0 && bracket == 0;
        match b {
            b'{' => brace += 1,
            b'}' => {
                brace = brace.saturating_sub(1);
                if brace == 0 && paren == 0 && bracket == 0 {
                    in_var_decl = false;
                    expect_var_ident = false;
                }
            }
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b';' if at_top => {
                in_var_decl = false;
                expect_var_ident = false;
            }
            b',' if at_top && in_var_decl => {
                expect_var_ident = true;
            }
            _ if is_ident_start(b) => {
                if let Some(word) = read_ident(bytes, &mut i) {
                    if at_top {
                        if matches!(
                            word.as_str(),
                            "var" | "let" | "const" | "function" | "class"
                        ) {
                            if matches!(word.as_str(), "var" | "let" | "const") {
                                in_var_decl = true;
                                expect_var_ident = true;
                            } else {
                                in_var_decl = false;
                                expect_var_ident = false;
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
                        } else if in_var_decl && expect_var_ident {
                            if !out.contains(&word) {
                                out.push(word);
                            }
                            expect_var_ident = false;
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
    crate::js::iframe_globals::cleanup_child_frame_state_for_nav(vm, doc_id);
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
