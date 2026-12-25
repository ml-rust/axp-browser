//! Dynamic DOM subresource discovery and epoch caching for benchmark-mode ticks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::dom::NodeKind;
use crate::js::{
    TurnState, decode_data_url_script, parse_dynamic_module_imports, parse_static_module_imports,
};

use super::bench::{
    MAX_MODULE_GRAPH_SCRIPTS, PendingScriptEntry, ScriptManifest, collect_inline_module_deps,
};
use super::frame_state::FrameState;
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};

pub(super) fn take_turn_state(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
) -> TurnState {
    let mut ls = std::mem::take(local_storage);
    if let Some(lines) = frame.pending_cookie_sync.take() {
        ls.insert(
            crate::js::dom_bridge_doc::COOKIE_SYNC_KEY.to_owned(),
            "1".to_owned(),
        );
        for (idx, line) in lines.into_iter().enumerate() {
            ls.insert(
                format!("{}{idx}", crate::js::dom_bridge_doc::COOKIE_IN_PREFIX),
                line,
            );
        }
    }
    TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: ls,
        session_storage: std::mem::take(&mut frame.session_storage),
        child_frames: std::mem::take(&mut frame.child_frames),
        frame_tree: std::mem::take(&mut frame.frame_tree),
    }
}

pub(super) fn restore_turn_state(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
    returned: TurnState,
) {
    (
        frame.dom,
        *local_storage,
        frame.session_storage,
        frame.child_frames,
        frame.frame_tree,
    ) = (
        returned.dom,
        returned.local_storage,
        returned.session_storage,
        returned.child_frames,
        returned.frame_tree,
    );
}

pub(super) fn push_inline_data_script(
    manifest: &mut ScriptManifest,
    base_url: &str,
    src: &str,
    is_module: bool,
    is_classic: bool,
) {
    let Some(decoded) = decode_data_url_script(src).filter(|s| !s.trim().is_empty()) else {
        return;
    };
    if is_module {
        collect_inline_module_deps(manifest, base_url, &decoded);
        manifest
            .entries
            .push(PendingScriptEntry::InlineModule(decoded));
    } else if is_classic {
        manifest
            .entries
            .push(PendingScriptEntry::InlineClassic(decoded));
    }
}

pub(super) fn is_stylesheet_rel(rel: Option<&str>) -> bool {
    rel.is_some_and(|v| {
        v.split_ascii_whitespace()
            .any(|t| t.eq_ignore_ascii_case("stylesheet"))
    })
}

pub(super) fn is_modulepreload_rel(rel: Option<&str>) -> bool {
    rel.is_some_and(|v| {
        v.split_ascii_whitespace()
            .any(|t| t.eq_ignore_ascii_case("modulepreload"))
    })
}

/// Queue resolved ES module URLs missed during runtime `import()` as `Script` fetch hints.
pub(super) fn append_missing_module_hints(
    frame: &mut FrameState,
    urls: &[String],
    max_hints: usize,
) {
    for raw_url in urls {
        if frame.pending_tick_subresources.len() >= max_hints
            || frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS
        {
            break;
        }
        let resolved = resolve_url_against_base(&frame.url, raw_url);
        if frame.module_sources.contains_key(&resolved)
            || !frame.seen_subresource_urls.insert(resolved.clone())
        {
            continue;
        }
        frame.module_script_urls.insert(resolved.clone());
        frame
            .pending_tick_subresources
            .push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                resolved,
            ));
    }
}

fn should_skip_subresource_src(src: &str, is_iframe: bool) -> bool {
    let is_data = src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
    let is_blob = src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"));
    is_data || (is_iframe && (is_blob || src.eq_ignore_ascii_case("about:blank")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SubresourceScanEpoch {
    frame_addr: usize,
    document_epoch: u64,
    root_epoch: u64,
    child_count: usize,
    child_digest: u64,
}

thread_local! {
    static SUBRESOURCE_SCAN_EPOCHS: RefCell<HashMap<u64, SubresourceScanEpoch>> =
        RefCell::new(HashMap::new());
}

fn current_scan_epoch(frame: &mut FrameState) -> SubresourceScanEpoch {
    let mut child_digest = 0u64;
    for (&slot, child) in &frame.child_frames {
        let mut h = DefaultHasher::new();
        (
            slot,
            child.generation,
            child.dom.mutation_epoch(),
            child.loaded,
        )
            .hash(&mut h);
        child_digest = child_digest.wrapping_add(h.finish());
    }
    let (agent_doc_count, agent_digest) =
        super::agent_routing::agent_pool_scan_digest(&mut frame.agent_pool);
    child_digest = child_digest.wrapping_add(agent_digest);
    SubresourceScanEpoch {
        frame_addr: std::ptr::from_ref(frame) as usize,
        document_epoch: frame.document_epoch,
        root_epoch: frame.dom.mutation_epoch(),
        child_count: frame.child_frames.len().saturating_add(agent_doc_count),
        child_digest,
    }
}

fn parse_iframe_seen_key(key: &str) -> Option<(u32, u32)> {
    let rest = key.strip_prefix("iframe:")?;
    let (slot_str, rest) = rest.split_once(':')?;
    let (gen_str, _) = rest.split_once(':')?;
    Some((slot_str.parse().ok()?, gen_str.parse().ok()?))
}

fn prune_stale_iframe_seen_urls(frame: &mut FrameState) {
    let dom = &frame.dom;
    let child_frames = &frame.child_frames;
    let pending_iframes = &frame.pending_iframes;
    let agent_pool = &frame.agent_pool;
    let frame_tree = &frame.frame_tree;
    frame.seen_subresource_urls.retain(|key| {
        let Some((slot, generation)) = parse_iframe_seen_key(key) else {
            return true;
        };
        let url_part = key.splitn(4, ':').nth(3).unwrap_or("");
        child_frames
            .get(&slot)
            .is_some_and(|c| c.generation == generation)
            || pending_iframes
                .get(&slot)
                .is_some_and(|p| p.generation == generation)
            || agent_pool.is_slot_loaded(slot, generation, url_part)
            || frame_tree.remote_child_for_slot(slot).is_some()
            || dom.get_checked(slot, generation).is_some_and(|n| {
                n.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) && dom.is_connected(slot)
            })
    });
}

fn queue_dynamic_modulepreload_hint(
    frame: &mut FrameState,
    href: &str,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    if should_skip_subresource_src(href, false)
        || frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS
    {
        return;
    }
    let resolved = resolve_url_against_base(&frame.url, href);
    if !frame.module_sources.contains_key(&resolved)
        && frame.seen_subresource_urls.insert(resolved.clone())
    {
        frame.module_script_urls.insert(resolved.clone());
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Script,
            resolved,
        ));
    }
}

/// Scan the live DOM tree (skipping inert `<template>` subtrees and `<script nomodule>`)
/// for any newly added `<script src>`, `<link rel="modulepreload">`, `<img src>`, or `<iframe>` elements.
/// Returns any newly discovered `<iframe srcdoc>` elements inside cross-origin agent docs.
pub(super) fn discover_dynamic_dom_subresources(
    frame: &mut FrameState,
    max_hints: usize,
) -> Vec<super::agent_nested::PendingAgentSrcdoc> {
    let scan_epoch = current_scan_epoch(frame);
    let unchanged = SUBRESOURCE_SCAN_EPOCHS.with(|c| {
        c.borrow()
            .get(&frame.frame_id)
            .is_some_and(|p| *p == scan_epoch)
    });
    if unchanged {
        return Vec::new();
    }
    prune_stale_iframe_seen_urls(frame);
    let mut newly_found = Vec::new();
    let mut stack = vec![frame.dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 200_000 {
            break;
        }
        visited = visited.saturating_add(1);
        scan_dom_node_for_subresources(frame, idx, max_hints, &mut stack, &mut newly_found);
    }
    let detached_imgs: Vec<u32> = frame
        .dom
        .iter_slots()
        .filter(|s| {
            s.tag().is_some_and(|t| t.eq_ignore_ascii_case("img"))
                && !frame.dom.is_connected(s.slot_index)
        })
        .map(|s| s.slot_index)
        .collect();
    for idx in detached_imgs {
        maybe_queue_dynamic_img(frame, idx, &mut newly_found);
    }
    super::agent_nested::collect_nested_iframe_hints(frame, &mut newly_found);
    let agent_srcdocs = super::agent_routing::collect_agent_iframe_hints(
        &mut frame.agent_pool,
        &frame.url,
        &mut frame.seen_subresource_urls,
        &frame.pending_tick_subresources,
        &mut newly_found,
    );
    commit_dynamic_subresource_hints(frame, newly_found, max_hints, scan_epoch);
    agent_srcdocs
}

fn scan_dom_node_for_subresources(
    frame: &mut FrameState,
    idx: u32,
    max_hints: usize,
    stack: &mut Vec<u32>,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let Some(slot) = frame.dom.get(idx) else {
        return;
    };
    if slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("template"))
    {
        return;
    }
    if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document) {
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    let Some(tag) = slot.tag() else {
        return;
    };
    if tag.eq_ignore_ascii_case("link") && is_modulepreload_rel(slot.attr("rel")) {
        if let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) {
            let href_owned = href.to_owned();
            queue_dynamic_modulepreload_hint(frame, &href_owned, newly_found);
        }
        return;
    }
    let is_script = tag.eq_ignore_ascii_case("script");
    let is_iframe = tag.eq_ignore_ascii_case("iframe");
    if tag.eq_ignore_ascii_case("img") {
        maybe_queue_dynamic_img(frame, idx, newly_found);
        return;
    }
    if (!is_script && !is_iframe) || (is_script && slot.attr("nomodule").is_some()) {
        return;
    }
    if is_iframe && let Some(srcdoc) = slot.attr("srcdoc") {
        let (slot_index, generation) = (slot.slot_index, slot.generation);
        let (sb, sd) = (slot.attr("sandbox").map(str::to_owned), srcdoc.to_owned());
        queue_dynamic_srcdoc_iframe(frame, slot_index, generation, &sd, sb.as_deref(), max_hints);
        return;
    }
    let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
        if is_script {
            let (slot_index, generation) = (slot.slot_index, slot.generation);
            let raw_type = slot.attr("type").map(str::trim).unwrap_or("").to_owned();
            maybe_queue_inline_script_module(frame, slot_index, generation, &raw_type, newly_found);
        }
        return;
    };
    if should_skip_subresource_src(src, is_iframe) {
        return;
    }
    let (slot_index, generation, src_owned) = (slot.slot_index, slot.generation, src.to_owned());
    let sandbox_opaque = is_iframe && crate::js::parse_iframe_sandbox_flags(slot.attr("sandbox")).0;
    queue_dynamic_src_hint(
        frame,
        is_iframe,
        slot_index,
        generation,
        src_owned,
        sandbox_opaque,
        newly_found,
    );
}

fn maybe_queue_inline_script_module(
    frame: &mut FrameState,
    slot_index: u32,
    generation: u32,
    raw_type: &str,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let is_importmap = raw_type.eq_ignore_ascii_case("importmap");
    if is_importmap || raw_type.eq_ignore_ascii_case("module") {
        collect_inline_script_module_hints(
            frame,
            slot_index,
            generation,
            is_importmap,
            newly_found,
        );
    }
}

fn maybe_queue_dynamic_img(
    frame: &mut FrameState,
    idx: u32,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let Some((slot_index, generation, src_owned)) = frame.dom.get(idx).and_then(|s| {
        let src = s.attr("src").map(str::trim).filter(|v| !v.is_empty())?;
        (!should_skip_subresource_src(src, false))
            .then(|| (s.slot_index, s.generation, src.to_owned()))
    }) else {
        return;
    };
    let resolved = resolve_url_against_base(&frame.url, &src_owned);
    if frame
        .seen_subresource_urls
        .insert(format!("img:{slot_index}:{generation}:{resolved}"))
    {
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Image,
            src_owned,
        ));
    }
}

fn queue_dynamic_src_hint(
    frame: &mut FrameState,
    is_iframe: bool,
    slot_index: u32,
    generation: u32,
    src_owned: String,
    sandbox_opaque: bool,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let resolved = resolve_url_against_base(&frame.url, &src_owned);
    if is_iframe {
        queue_dynamic_iframe_hint(
            frame,
            slot_index,
            generation,
            &src_owned,
            &resolved,
            sandbox_opaque,
            newly_found,
        );
    } else if frame
        .seen_subresource_urls
        .insert(format!("script:{slot_index}:{generation}:{resolved}"))
    {
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Script,
            src_owned,
        ));
    }
}

fn commit_dynamic_subresource_hints(
    frame: &mut FrameState,
    newly_found: Vec<WireSubresourceHint>,
    max_hints: usize,
    scan_epoch: SubresourceScanEpoch,
) {
    let mut truncated = false;
    for hint in newly_found {
        if frame.pending_tick_subresources.len() >= max_hints {
            truncated = true;
            break;
        }
        frame.pending_tick_subresources.push(hint);
    }
    if !truncated {
        SUBRESOURCE_SCAN_EPOCHS.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() > 256 && !map.contains_key(&frame.frame_id) {
                map.clear();
            }
            map.insert(frame.frame_id, scan_epoch);
        });
    }
}

fn queue_dynamic_srcdoc_iframe(
    frame: &mut FrameState,
    slot_index: u32,
    generation: u32,
    srcdoc: &str,
    sandbox_attr: Option<&str>,
    max_hints: usize,
) {
    let key = format!("srcdoc:{slot_index}:{generation}:{}", srcdoc.len());
    let loaded = frame
        .child_frames
        .get(&slot_index)
        .is_some_and(|c| c.generation == generation && c.loaded && c.url == "about:srcdoc");
    let pending = frame
        .pending_iframes
        .get(&slot_index)
        .is_some_and(|p| p.generation == generation && p.resolved_url == "about:srcdoc");
    if loaded || pending || !frame.seen_subresource_urls.insert(key) {
        return;
    }
    let (opaque_origin, allow_scripts) = crate::js::parse_iframe_sandbox_flags(sandbox_attr);
    let child_dom = crate::dom::parse_html_chunked(srcdoc);
    let base_url = frame.url.clone();
    let (pending_script_urls, pending_script_order, import_map) = if allow_scripts {
        let manifest = super::bench::collect_ordered_scripts(&child_dom, &base_url);
        let im = std::sync::Arc::new(manifest.import_map);
        let missing = super::subresource_ingest::collect_iframe_missing_scripts(
            frame,
            &im,
            &manifest.entries,
            &base_url,
            max_hints,
        );
        (missing, manifest.entries, im)
    } else {
        (
            std::collections::HashSet::new(),
            Vec::new(),
            std::sync::Arc::new(crate::js::ImportMap::default()),
        )
    };
    frame.child_frames.insert(
        slot_index,
        crate::js::ChildFrameDoc {
            dom: child_dom,
            url: "about:srcdoc".to_owned(),
            generation,
            loaded: false,
            write_buf: String::new(),
            opaque_origin,
            allow_scripts,
            inherited_origin_url: Some(base_url),
        },
    );
    frame.pending_iframes.insert(
        slot_index,
        super::frame_state::PendingIframeLoad {
            generation,
            resolved_url: "about:srcdoc".to_owned(),
            pending_script_urls,
            pending_script_order,
            import_map,
        },
    );
}

fn queue_dynamic_iframe_hint(
    frame: &mut FrameState,
    slot_index: u32,
    generation: u32,
    src: &str,
    resolved: &str,
    sandbox_opaque: bool,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let no_frag = strip_url_fragment(resolved);
    let key = format!("iframe:{slot_index}:{generation}:{no_frag}");
    let loaded = frame.child_frames.get(&slot_index).is_some_and(|c| {
        c.generation == generation && c.loaded && strip_url_fragment(&c.url) == no_frag
    }) || frame
        .agent_pool
        .is_slot_loaded(slot_index, generation, no_frag)
        || frame
            .frame_tree
            .remote_child_for_slot(slot_index)
            .and_then(|fid| frame.frame_tree.node(fid))
            .is_some_and(|n| strip_url_fragment(&n.url) == no_frag);
    let pending = frame.pending_iframes.get(&slot_index).is_some_and(|p| {
        p.generation == generation && strip_url_fragment(&p.resolved_url) == no_frag
    });
    let queued = has_document_hint(
        &frame.pending_tick_subresources,
        &frame.url,
        src,
        resolved,
        Some(slot_index),
    ) || has_document_hint(newly_found, &frame.url, src, resolved, Some(slot_index));
    if !loaded && !pending && !queued && frame.seen_subresource_urls.insert(key) {
        let mut hint = WireSubresourceHint::get(WireSubresourceKind::Document, src.to_owned());
        hint.iframe_slot = Some(slot_index);
        frame.styles_dirty = true;
        frame.layout_dirty = true;
        hint.iframe_size = Some(super::iframe_paint::compute_iframe_viewport_size(
            frame, slot_index,
        ));
        if sandbox_opaque {
            hint.request_origin = Some("null".to_owned());
        }
        newly_found.push(hint);
    }
}

fn collect_inline_script_module_hints(
    frame: &mut FrameState,
    slot_index: u32,
    generation: u32,
    is_importmap: bool,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    if is_importmap {
        let key = format!("importmap:{slot_index}:{generation}");
        if frame.seen_subresource_urls.insert(key) {
            let text = frame.dom.text_content(slot_index);
            if !text.trim().is_empty() {
                let base = frame.url.clone();
                let _ =
                    Arc::make_mut(&mut frame.import_map).merge_json_with_base(&text, Some(&base));
            }
        }
        return;
    }
    let text = frame.dom.text_content(slot_index);
    if text.trim().is_empty() {
        return;
    }
    let mut specs = parse_static_module_imports(&text);
    for dyn_spec in parse_dynamic_module_imports(&text) {
        if !specs.contains(&dyn_spec) {
            specs.push(dyn_spec);
        }
    }
    for spec in specs {
        if frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            break;
        }
        let Some(resolved) = frame.import_map.resolve(&spec, Some(&frame.url)) else {
            continue;
        };
        if !frame.module_sources.contains_key(&resolved)
            && frame.seen_subresource_urls.insert(resolved.clone())
        {
            frame.module_script_urls.insert(resolved.clone());
            newly_found.push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                resolved,
            ));
        }
    }
}

pub(super) fn apply_nav_outcome(frame: &mut FrameState, outcome: &crate::js::JsRunOutcome) {
    if let Some(url) = outcome.last_url.as_deref()
        && !url.is_empty()
        && crate::js::location::is_same_origin_document_url(&frame.url, url)
    {
        frame.url = url.to_owned();
    }
    if let Some(ref url) = outcome.pending_navigation_url {
        frame.pending_navigation = Some((url.clone(), outcome.pending_navigation_replace));
    }
}

pub(super) fn find_selector_text(
    dom: &crate::dom::SlabDom,
    styles: Option<&crate::css::StyleMap>,
    list: &crate::css::SelectorList,
) -> (bool, Option<String>) {
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 65_536 {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if matches!(slot.kind, crate::dom::NodeKind::Element { .. })
            && crate::css::selector_list_matches(dom, slot.slot_index, list)
        {
            let text = match styles {
                Some(map) => dom.inner_text_with_styles(slot.slot_index, map),
                None => dom.inner_text(slot.slot_index),
            };
            return (true, Some(text));
        }
        stack.extend(slot.children.iter().rev().copied());
    }
    (false, None)
}

pub(super) struct FetchSubresourceMeta {
    pub(super) request_id: Option<u64>,
    pub(super) url: String,
    pub(super) method: String,
    pub(super) body_hash: String,
    pub(super) credentials: String,
    pub(super) timed_out: bool,
    pub(super) cache_headers: Vec<(String, String)>,
}

pub(super) fn parse_fetch_subresource_meta(
    headers: &[(String, String)],
) -> Option<FetchSubresourceMeta> {
    let request_id = headers.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("x-axp-request-id")
            .then(|| value.trim().parse::<u64>().ok())
            .flatten()
    });
    let url = headers.iter().find_map(|(name, value)| {
        let is_url_hdr = name.eq_ignore_ascii_case("x-axp-url")
            || name.eq_ignore_ascii_case("content-location")
            || name.eq_ignore_ascii_case("location");
        let trimmed = value.trim();
        (is_url_hdr && !trimmed.is_empty()).then(|| trimmed.to_owned())
    })?;
    let method = headers
        .iter()
        .find_map(|(name, value)| {
            let trimmed = value.trim();
            (name.eq_ignore_ascii_case("x-axp-method") && !trimmed.is_empty())
                .then(|| trimmed.to_ascii_uppercase())
        })
        .unwrap_or_else(|| "GET".to_owned());
    let body_hash = headers
        .iter()
        .find_map(|(name, value)| {
            let trimmed = value.trim();
            (name.eq_ignore_ascii_case("x-axp-body-hash") && !trimmed.is_empty())
                .then(|| trimmed.to_owned())
        })
        .unwrap_or_default();
    let credentials = headers
        .iter()
        .find_map(|(name, value)| {
            let trimmed = value.trim();
            (name.eq_ignore_ascii_case("x-axp-credentials") && !trimmed.is_empty())
                .then(|| axp_browser_ipc::WireCredentialsMode::from_header_str(trimmed))
        })
        .unwrap_or(axp_browser_ipc::WireCredentialsMode::SameOrigin)
        .as_header_str()
        .to_owned();
    let timed_out = headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("x-axp-timeout") && value.trim() == "1");
    let cache_headers = headers
        .iter()
        .filter_map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            lower
                .strip_prefix("x-axp-cache-")
                .map(|stripped| (stripped.to_owned(), value.clone()))
        })
        .collect();
    Some(FetchSubresourceMeta {
        request_id,
        url,
        method,
        body_hash,
        credentials,
        timed_out,
        cache_headers,
    })
}

pub(super) fn subresource_url_header(headers: &[(String, String)]) -> Option<String> {
    headers.iter().find_map(|(name, value)| {
        let is_url_hdr = name.eq_ignore_ascii_case("x-axp-url")
            || name.eq_ignore_ascii_case("content-location")
            || name.eq_ignore_ascii_case("location");
        let trimmed = value.trim();
        (is_url_hdr && !trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

pub(super) fn find_matching_dynamic_tag_slots(
    frame: &FrameState,
    tag_name: &str,
    raw_url: &str,
) -> Vec<(u32, u32)> {
    let resolved = super::subresource_ingest::resolve_url_against_base(&frame.url, raw_url);
    frame
        .dom
        .iter_slots()
        .filter_map(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag_name))
                || (!tag_name.eq_ignore_ascii_case("img")
                    && !frame.dom.is_connected(slot.slot_index))
                || frame
                    .completed_script_slots
                    .contains(&(slot.slot_index, slot.generation))
            {
                return None;
            }
            let src = slot.attr("src")?.trim();
            let slot_resolved =
                super::subresource_ingest::resolve_url_against_base(&frame.url, src);
            (slot_resolved == resolved || src == raw_url)
                .then_some((slot.slot_index, slot.generation))
        })
        .collect()
}

fn has_document_hint(
    hints: &[WireSubresourceHint],
    base_url: &str,
    src: &str,
    resolved: &str,
    iframe_slot: Option<u32>,
) -> bool {
    let target = strip_url_fragment(resolved);
    let src_no_frag = strip_url_fragment(src);
    hints.iter().any(|h| {
        if h.kind != WireSubresourceKind::Document {
            return false;
        }
        if let (Some(want), Some(have)) = (iframe_slot, h.iframe_slot) {
            return want == have;
        }
        strip_url_fragment(&h.raw_url) == src_no_frag
            || strip_url_fragment(&resolve_url_against_base(base_url, &h.raw_url)) == target
    })
}

pub(super) fn record_turn_subresource_hints(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    append_missing_module_hints(frame, &outcome.missing_module_urls, max_hints);
    super::frame_state::append_pending_fetch_hints(
        &mut frame.pending_tick_subresources,
        &outcome.pending_fetches,
    );
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireSubresourceKind};

    use crate::engine::CoreRenderer;
    use crate::subresource::CompletedSubresource;

    #[test]
    fn modulepreload_emits_script_hint_and_loads_transitive_module_graph() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <link rel="modulepreload" href="/_astro/chunk.js">
        </head><body><div id="out"></div></body></html>"#;
        let reply = renderer
            .open_url(
                1,
                "https://example.test/app/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open modulepreload page");
        let (frame_id, subresources) = match reply {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && (h.raw_url == "/_astro/chunk.js"
                        || h.raw_url == "https://example.test/_astro/chunk.js")
            }),
            "expected modulepreload Script hint, got {subresources:?}"
        );

        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/_astro/chunk.js".to_owned(),
                ),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "content-type".to_owned(),
                    "application/javascript".to_owned(),
                ),
            ],
            body: b"import { helper } from './dep.js'; export const x = helper();".to_vec(),
        });

        let tick = renderer.tick_frame(frame_id, 0).expect("tick frame");
        let pending = match tick {
            RendererToHost::TickFrameResult {
                pending_subresources,
                ..
            } => pending_subresources,
            other => panic!("expected TickFrameResult, got {other:?}"),
        };
        assert!(
            pending.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "https://example.test/_astro/dep.js"
            }),
            "expected transitive static import Script hint, got {pending:?}"
        );
        assert!(
            renderer.last_script_error(frame_id).is_none(),
            "modulepreload chunk must not be executed as classic script"
        );
    }

    #[test]
    fn runtime_dynamic_import_miss_emits_deduplicated_script_hint() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <astro-island component-url="/_astro/AccountMenu.js"></astro-island>
            <script>
                setTimeout(function() {
                    var el = document.querySelector('astro-island');
                    import(el.getAttribute('component-url')).catch(function() {});
                }, 0);
            </script>
        </body></html>"#;
        let reply = renderer
            .open_url(1, "https://example.test/index.html", Some(html), Vec::new())
            .expect("open dynamic import page");
        let (frame_id, initial_subs) = match reply {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        let tick = renderer.tick_frame(frame_id, 16).expect("tick frame");
        let tick_subs = match tick {
            RendererToHost::TickFrameResult {
                pending_subresources,
                ..
            } => pending_subresources,
            other => panic!("expected TickFrameResult, got {other:?}"),
        };
        let target = "https://example.test/_astro/AccountMenu.js";
        let found_initial = initial_subs
            .iter()
            .any(|h| h.kind == WireSubresourceKind::Script && h.raw_url == target);
        let found_tick = tick_subs
            .iter()
            .any(|h| h.kind == WireSubresourceKind::Script && h.raw_url == target);
        assert!(
            found_initial || found_tick,
            "expected dynamic import Script hint for {target}, initial={initial_subs:?}, tick={tick_subs:?}"
        );
    }

    #[test]
    fn acid3_data_url_scripts_run_inline_without_http_hints_and_fire_onload() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script src="data:text/javascript,d1%20%3D%20'one'%3B"></script>
            <script src="data:text/javascript;base64,ZDIgPSAndHdvJzs%3D"></script>
            <script src="data:text/javascript;base64,%5a%44%4d%67%50%53%41%6e%64%47%68%79%5a%57%55%6e%4f%77%3D%3D"></script>
            <script src="data:text/javascript;base64,%20ZD%20Qg%0D%0APS%20An%20Zm91cic%0D%0A%207%20"></script>
            <script src="data:text/javascript,d5%20%3D%20'five%5Cu0027s'%3B"></script>
            <script>window.afterInline = [d1, d2, d3, d4, d5].join(',');</script>
        </head><body onload="document.getElementById('out').textContent = window.afterInline + '|onload';">
            <div id="out">pending</div>
        </body></html>"#;
        let reply = renderer
            .open_url(1, "http://acid3.acidtests.org/", Some(html), Vec::new())
            .expect("open acid3 data script page");
        let (frame_id, subresources) = match reply {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(
            subresources
                .iter()
                .all(|h| h.kind != WireSubresourceKind::Script),
            "data: scripts must not emit HTTP Script hints, got {subresources:?}"
        );
        let query = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out");
        let text = match query {
            RendererToHost::QuerySelectorTextResult { text, .. } => text,
            other => panic!("expected QuerySelectorTextResult, got {other:?}"),
        };
        assert_eq!(text.as_deref(), Some("one,two,three,four,five's|onload"));
    }

    #[test]
    fn external_module_awaits_literal_dynamic_import_before_evaluating() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script type="module" src="/assets/app.js"></script>
        </head><body><div id="out">pending</div></body></html>"#;
        let reply = renderer
            .open_url(1, "https://example.test/index.html", Some(html), Vec::new())
            .expect("open page");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        };
        let app_js = r#"
            import("./roundRect.js").then(
                (mod) => { document.getElementById("out").textContent = "ok:" + mod.value; },
                (err) => { document.getElementById("out").textContent = "err:" + err; }
            );
        "#;
        let dep_js = "export const value = 42;";
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/assets/app.js".to_owned(),
                ),
                (
                    "content-type".to_owned(),
                    "application/javascript".to_owned(),
                ),
            ],
            body: app_js.as_bytes().to_vec(),
        });
        let before = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query before dep");
        let before_text = match before {
            RendererToHost::QuerySelectorTextResult { text, .. } => text,
            other => panic!("expected QuerySelectorTextResult, got {other:?}"),
        };
        assert_eq!(before_text.as_deref(), Some("pending"));

        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/assets/roundRect.js".to_owned(),
                ),
                (
                    "content-type".to_owned(),
                    "application/javascript".to_owned(),
                ),
            ],
            body: dep_js.as_bytes().to_vec(),
        });
        let _ = renderer.tick_frame(frame_id, 16).expect("tick frame");
        let after = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query after dep");
        let after_text = match after {
            RendererToHost::QuerySelectorTextResult { text, .. } => text,
            other => panic!("expected QuerySelectorTextResult, got {other:?}"),
        };
        assert_eq!(after_text.as_deref(), Some("ok:42"));
    }

    #[test]
    fn external_module_awaits_single_quoted_dynamic_import_chunk() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script type="module" src="/assets/main.js"></script>
        </head><body><div id="out">pending</div></body></html>"#;
        let reply = renderer
            .open_url(1, "https://example.test/index.html", Some(html), Vec::new())
            .expect("open page");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        };
        let main_js = r#"
            import(/* lazy */ './chunk-abc.js').then(
                (mod) => { document.getElementById("out").textContent = "chunk:" + mod.label; },
                (err) => { document.getElementById("out").textContent = "err:" + err; }
            );
        "#;
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/assets/main.js".to_owned(),
                ),
                (
                    "content-type".to_owned(),
                    "application/javascript".to_owned(),
                ),
            ],
            body: main_js.as_bytes().to_vec(),
        });
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://example.test/assets/chunk-abc.js"),
            "single-quoted dynamic import must be queued in pending_script_urls"
        );
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/assets/chunk-abc.js".to_owned(),
                ),
                (
                    "content-type".to_owned(),
                    "application/javascript".to_owned(),
                ),
            ],
            body: br#"export const label = "loaded";"#.to_vec(),
        });
        let _ = renderer.tick_frame(frame_id, 16).expect("tick frame");
        let after = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query after chunk");
        let after_text = match after {
            RendererToHost::QuerySelectorTextResult { text, .. } => text,
            other => panic!("expected QuerySelectorTextResult, got {other:?}"),
        };
        assert_eq!(after_text.as_deref(), Some("chunk:loaded"));
    }
}
