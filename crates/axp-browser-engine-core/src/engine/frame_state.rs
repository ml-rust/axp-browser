//! Per-frame document, layout, and IME trace state for [`super::CoreRenderer`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind, fnv1a_64_hex};
use url::Url;

use super::bench::PendingScriptEntry;
use super::bench_subresources::{is_modulepreload_rel, is_stylesheet_rel};
use super::frame_state_scripts::elapsed_us;
use super::frame_tree::EngineFrameTree;
pub(super) use super::ime::ImeTraceEvent;
use super::subresource_ingest::resolve_url_against_base;
use crate::css::{
    InteractionState, MediaEnv, StyleMap, compute_styles, recompute_styles_incremental,
};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::js::{
    ChildFrameDoc, FarblingSeed, ImportMap, JsLimits, JsPendingFetch, JsRealmActor, JsRunOutcome,
    ModuleFetchResponse, RafMode, TurnState, collect_script_items, has_body_onload_attr,
};
use crate::layout::{LayoutTree, Viewport, compute_layout, compute_layout_with_fonts};

pub(super) type FetchCacheMap = crate::js::FetchCacheMap;

#[derive(Debug)]
pub(super) struct PendingIframeLoad {
    pub(super) generation: u32,
    pub(super) resolved_url: String,
    pub(super) pending_script_urls: HashSet<String>,
    pub(super) pending_script_order: Vec<PendingScriptEntry>,
    pub(super) import_map: Arc<ImportMap>,
}

#[derive(Debug)]
pub(super) struct FrameState {
    pub(super) tab_id: u64,
    pub(super) frame_id: u64,
    pub(super) origin_id: u64,
    pub(super) document_epoch: u64,
    pub(super) url: String,
    pub(super) mutation_seq: u64,
    pub(super) cursor: u64,
    pub(super) dom: SlabDom,
    pub(super) styles: StyleMap,
    pub(super) layout: LayoutTree,
    pub(super) styles_dirty: bool,
    pub(super) layout_dirty: bool,
    pub(super) layout_partial: bool,
    pub(super) viewport: Viewport,
    pub(super) ime_events: Vec<ImeTraceEvent>,
    pub(super) ime_seq: u64,
    pub(super) ime_cancelled: bool,
    pub(super) focused_slot: Option<(u32, u32)>,
    pub(super) focused_frame_id: Option<u64>,
    pub(super) last_pointer_xy: Option<(u32, u32)>,
    pub(super) hovered_slot: Option<(u32, u32)>,
    pub(super) pointer_down_slot: Option<(u32, u32)>,
    pub(super) video_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    pub(super) canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    pub(super) first_script_error: Option<String>,
    pub(super) last_script_error: Option<String>,
    pub(super) console_logs: Vec<String>,
    pub(super) console_errors: Vec<(Option<u32>, String)>,
    pub(super) unhandled_rejections: Vec<(Option<u32>, String)>,
    pub(super) layout_us: u32,
    pub(super) paint_us: u32,
    pub(super) script_us: u32,
    pub(super) last_frame_bytes: u64,
    pub(super) pending_fetch_urls: HashSet<(String, String, String, String)>,
    pub(super) module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    pub(super) module_script_urls: HashSet<String>,
    pub(super) pending_script_urls: HashSet<String>,
    pub(super) failed_script_urls: HashSet<String>,
    pub(super) pending_script_order: Vec<PendingScriptEntry>,
    pub(super) script_sources: HashMap<String, Arc<str>>,
    pub(super) import_map: Arc<ImportMap>,
    pub(super) lifecycle_dispatched: bool,
    pub(super) seen_subresource_urls: HashSet<String>,
    pub(super) completed_script_slots: HashSet<(u32, u32)>,
    pub(super) executed_script_slots: HashSet<(u32, u32)>,
    pub(super) pending_tick_subresources: Vec<WireSubresourceHint>,
    pub(super) pending_cancelled_fetch_ids: Vec<u64>,
    pub(super) pending_cookie_writes: Vec<(String, String)>,
    pub(super) pending_child_storage_writes: Vec<(String, String, Option<String>)>,
    pub(super) pending_cross_process_messages: Vec<axp_browser_ipc::WireCrossProcessMessage>,
    pub(super) pending_idb_ops: Vec<axp_browser_ipc::WireIdbOp>,
    pub(super) pending_realtime_commands: Vec<axp_browser_ipc::WireRealtimeCommand>,
    pub(super) pending_realtime_events: Vec<axp_browser_ipc::WireRealtimeEvent>,
    pub(super) pending_cookie_sync: Option<Vec<String>>,
    pub(super) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(super) frame_tree: EngineFrameTree,
    pub(super) agent_pool: super::agent_pool::AgentPool,
    pub(super) port_table: super::port_table::MessagePortTable,
    pub(super) pending_iframes: HashMap<u32, PendingIframeLoad>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
    pub(super) session_storage: HashMap<String, String>,
    pub(super) js_raf_mode: RafMode,
    pub(super) js_farbling_seed: Option<FarblingSeed>,
    pub(super) js_epoch: u64,
    pub(super) js_actor: Option<JsRealmActor>,
    pub(super) allow_jit: bool,
    pub(super) pending_dialogs: Vec<axp_browser_ipc::WireDialogEvent>,
    pub(super) pending_navigation: Option<(String, bool)>,
    pub(super) cosmetic_selectors: Vec<String>,
    pub(super) font_faces: crate::font_face::FontFaceRegistry,
}

impl FrameState {
    pub(super) fn reset_js_realm(&mut self) {
        self.js_epoch = self.document_epoch;
        if let Some(actor) = self.js_actor.as_mut() {
            actor.reset_epoch(self.document_epoch);
        }
        self.video_frames.clear();
        self.canvas_frames.clear();
        self.pending_navigation = None;
        self.completed_script_slots.clear();
        self.executed_script_slots.clear();
        self.pending_cancelled_fetch_ids.clear();
        self.pending_cookie_writes.clear();
        self.pending_cross_process_messages.clear();
        self.pending_idb_ops.clear();
        self.pending_realtime_commands.clear();
        self.pending_realtime_events.clear();
        self.pending_cookie_sync = None;
        self.focused_frame_id = None;
        self.last_pointer_xy = None;
    }

    pub(super) fn interaction_state(&self) -> InteractionState {
        let live = |pair: Option<(u32, u32)>| {
            pair.and_then(|(slot, slot_gen)| self.dom.get_checked(slot, slot_gen).map(|_| slot))
        };
        InteractionState {
            hovered_slot: live(self.hovered_slot),
            focused_slot: live(self.focused_slot),
            active_slot: live(self.pointer_down_slot),
        }
    }

    pub(crate) fn recompute_styles(&mut self) {
        let interaction = self.interaction_state();
        let (full, roots) = self.dom.take_style_dirty();
        let _ = recompute_styles_incremental(
            &self.dom,
            &mut self.styles,
            &roots,
            full,
            &MediaEnv::default(),
            &self.cosmetic_selectors,
            &interaction,
        );
        self.styles_dirty = false;
    }

    pub(crate) fn ensure_layout_fresh(&mut self) {
        if self.styles_dirty {
            self.recompute_styles();
        }
        if self.layout_dirty {
            self.layout =
                compute_layout_with_fonts(&self.dom, &self.styles, self.viewport, &self.font_faces);
            self.layout_dirty = false;
            self.layout_partial = true;
        }
    }
}

pub(super) fn normalized_origin(url: &str) -> String {
    Url::parse(url)
        .map(|parsed| parsed.origin().ascii_serialization())
        .unwrap_or_else(|_| "null".to_owned())
}

pub(super) use super::navigation::{diff_local_storage, merge_local_storage_seed, schemeful_site};

pub(super) fn collect_pending_fetch_keys(
    subresources: &[WireSubresourceHint],
) -> HashSet<(String, String, String, String)> {
    subresources
        .iter()
        .filter(|hint| hint.kind == WireSubresourceKind::Fetch)
        .map(|hint| {
            let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
            let body_hash = hint.body.as_deref().map_or_else(String::new, fnv1a_64_hex);
            let credentials = hint.credentials.as_header_str().to_owned();
            (method, hint.raw_url.clone(), body_hash, credentials)
        })
        .collect()
}

pub(super) struct BuiltDocumentState {
    pub(super) dom: SlabDom,
    pub(super) viewport: Viewport,
    pub(super) styles: StyleMap,
    pub(super) layout: LayoutTree,
    pub(super) last_script_error: Option<String>,
    pub(super) console_logs: Vec<String>,
    pub(super) console_errors: Vec<(Option<u32>, String)>,
    pub(super) unhandled_rejections: Vec<(Option<u32>, String)>,
    pub(super) layout_us: u32,
    pub(super) script_us: u32,
    pub(super) pending_fetches: Vec<JsPendingFetch>,
    pub(super) missing_module_urls: Vec<String>,
    pub(super) canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    pub(super) pending_navigation: Option<(String, bool)>,
    pub(super) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(super) frame_tree: EngineFrameTree,
    pub(super) js_actor: Option<JsRealmActor>,
    pub(super) pending_cookie_writes: Vec<(String, String)>,
    pub(super) pending_idb_ops: Vec<axp_browser_ipc::WireIdbOp>,
    pub(super) pending_realtime_commands: Vec<axp_browser_ipc::WireRealtimeCommand>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn take_frame_turn(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
) -> TurnState {
    TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(&mut frame.session_storage),
        child_frames: std::mem::take(&mut frame.child_frames),
        frame_tree: std::mem::take(&mut frame.frame_tree),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_document_state(
    url: &str,
    mut dom: SlabDom,
    document_epoch: u64,
    limits: JsLimits,
    defer_scripts: bool,
    skip_modules: bool,
    local_storage: &mut HashMap<String, String>,
    session_storage: &mut HashMap<String, String>,
    preserved_root_name: Option<&str>,
    pending_idb_seed: Vec<axp_browser_ipc::WireIdbDbSeed>,
) -> BuiltDocumentState {
    let mut viewport = Viewport::default();
    let has_scripts =
        !defer_scripts && (!collect_script_items(&dom).is_empty() || has_body_onload_attr(&dom));
    let script_start = std::time::Instant::now();
    let mut initial_tree = EngineFrameTree::new(0, url);
    if let Some(name) = preserved_root_name
        && !name.is_empty()
    {
        initial_tree.set_name(0, name);
    }
    let (outcome, last_script_error, mut child_frames, mut frame_tree, js_actor) = if has_scripts {
        let mut actor = JsRealmActor::new(document_epoch);
        let idb_seed = pending_idb_seed;
        if !idb_seed.is_empty() {
            actor.set_idb_seed(idb_seed);
        }
        let turn_state = TurnState {
            dom: std::mem::take(&mut dom),
            local_storage: std::mem::take(local_storage),
            session_storage: std::mem::take(session_storage),
            child_frames: HashMap::new(),
            frame_tree: initial_tree,
        };
        let (returned, outcome, err) = actor.eval_document_scripts(
            turn_state,
            limits,
            Some(url.to_owned()),
            Some(0),
            skip_modules,
            Arc::new(FetchCacheMap::default()),
            Arc::new(HashMap::new()),
            limits.raf_mode,
            None,
        );
        dom = returned.dom;
        *local_storage = returned.local_storage;
        *session_storage = returned.session_storage;
        (
            outcome,
            err.map(|e| e.to_string()),
            returned.child_frames,
            returned.frame_tree,
            Some(actor),
        )
    } else {
        (
            JsRunOutcome::default(),
            None,
            HashMap::new(),
            initial_tree,
            None,
        )
    };
    let script_us = if has_scripts {
        elapsed_us(script_start)
    } else {
        0
    };
    if let Some((x, y)) = outcome.scroll_to {
        viewport.scroll_x = x.max(0.0);
        viewport.scroll_y = y.max(0.0);
    }
    super::iframe_paint::populate_static_srcdoc_children(
        &dom,
        url,
        &mut child_frames,
        &mut frame_tree,
    );
    let styles = compute_styles(&dom);
    dom.clear_style_dirty();
    let layout_start = std::time::Instant::now();
    let layout = compute_layout(&dom, &styles, viewport);
    let layout_us = elapsed_us(layout_start);
    BuiltDocumentState {
        dom,
        viewport,
        styles,
        layout,
        last_script_error,
        console_logs: outcome.console_logs,
        console_errors: outcome.console_errors,
        unhandled_rejections: outcome.unhandled_rejections,
        layout_us,
        script_us,
        pending_fetches: outcome.pending_fetches,
        missing_module_urls: outcome.missing_module_urls,
        canvas_frames: outcome.canvas_frames,
        pending_navigation: outcome
            .pending_navigation_url
            .map(|u| (u, outcome.pending_navigation_replace)),
        child_frames,
        frame_tree,
        js_actor,
        pending_cookie_writes: outcome.cookie_writes,
        pending_idb_ops: outcome.idb_ops,
        pending_realtime_commands: outcome.realtime_commands,
    }
}

pub(super) use super::ime::{record_ime_cancel, record_ime_sequence};

pub(super) fn discover_subresource_hints(
    dom: &SlabDom,
    max_hints: usize,
) -> Vec<WireSubresourceHint> {
    let mut hints: Vec<WireSubresourceHint> = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 200_000 {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            continue;
        }
        if matches!(
            slot.kind,
            crate::dom::NodeKind::Element { .. } | crate::dom::NodeKind::Document
        ) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
        let Some((kind, raw_url)) = slot_subresource_hint(slot) else {
            continue;
        };
        let trimmed = raw_url.trim();
        if trimmed.is_empty() || is_data_url(trimmed) {
            continue;
        }
        let is_document = kind == WireSubresourceKind::Document;
        if !is_document
            && hints
                .iter()
                .any(|hint| hint.kind == kind && hint.raw_url == trimmed)
        {
            continue;
        }
        let mut hint = WireSubresourceHint::get(kind, trimmed.to_owned());
        if is_document {
            hint.iframe_slot = Some(slot.slot_index);
            hint.iframe_size = Some(super::iframe_paint::iframe_attr_viewport_size(
                dom,
                slot.slot_index,
            ));
            if crate::js::parse_iframe_sandbox_flags(slot.attr("sandbox")).0 {
                hint.request_origin = Some("null".to_owned());
            }
        }
        hints.push(hint);
        if hints.len() >= max_hints {
            break;
        }
    }
    hints
}

pub(super) fn seed_seen_subresources(
    base_url: &str,
    dom: &SlabDom,
    hints: &[WireSubresourceHint],
) -> HashSet<String> {
    let mut seen: HashSet<String> = hints
        .iter()
        .map(|h| resolve_url_against_base(base_url, &h.raw_url))
        .collect();
    for slot in dom.iter_slots() {
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
            && let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty())
        {
            let resolved = resolve_url_against_base(base_url, src);
            seen.insert(format!(
                "script:{}:{}:{resolved}",
                slot.slot_index, slot.generation
            ));
        }
    }
    seen
}

pub(super) fn append_pending_fetch_hints(
    hints: &mut Vec<WireSubresourceHint>,
    pending_fetches: &[JsPendingFetch],
) {
    for pf in pending_fetches {
        let trimmed = pf.url.trim();
        if trimmed.is_empty() || is_data_url(trimmed) {
            continue;
        }
        hints.push(WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: trimmed.to_owned(),
            method: Some(pf.method.clone()),
            headers: pf.headers.clone(),
            body: pf.body.clone(),
            credentials: pf.credentials,
            timeout_ms: pf.timeout_ms,
            request_id: Some(pf.request_id),
            revalidation_etag: pf.revalidation_etag.clone(),
            request_origin: pf.request_origin.clone(),
            iframe_slot: None,
            iframe_size: None,
        });
    }
}

pub(super) fn drain_subresource_hints(
    queue: &mut Vec<WireSubresourceHint>,
    max_hints: usize,
) -> Vec<WireSubresourceHint> {
    if queue.len() <= max_hints {
        return std::mem::take(queue);
    }
    let rest = queue.split_off(max_hints);
    std::mem::replace(queue, rest)
}

fn slot_subresource_hint(slot: &NodeSlot) -> Option<(WireSubresourceKind, &str)> {
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("img") {
        return slot.attr("src").map(|u| (WireSubresourceKind::Image, u));
    }
    if tag.eq_ignore_ascii_case("link") {
        let rel = slot.attr("rel");
        let kind = if is_stylesheet_rel(rel) {
            Some(WireSubresourceKind::Stylesheet)
        } else if is_modulepreload_rel(rel) {
            Some(WireSubresourceKind::Script)
        } else {
            None
        };
        return kind.and_then(|k| slot.attr("href").map(|u| (k, u)));
    }
    if tag.eq_ignore_ascii_case("script") && slot.attr("nomodule").is_none() {
        return slot.attr("src").map(|u| (WireSubresourceKind::Script, u));
    }
    if tag.eq_ignore_ascii_case("iframe") {
        return slot
            .attr("src")
            .filter(|u| !u.trim().eq_ignore_ascii_case("about:blank"))
            .map(|u| (WireSubresourceKind::Document, u));
    }
    None
}

fn is_data_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

pub(super) fn append_external_stylesheet(dom: &mut SlabDom, css: &str) {
    let parent = find_element_slot(dom, "head")
        .or_else(|| find_element_slot(dom, "html"))
        .unwrap_or_else(|| dom.document_slot());
    let style_slot = dom.alloc_slot(
        NodeKind::Element {
            tag: "style".to_owned(),
        },
        Vec::new(),
    );
    let text_slot = dom.alloc_slot(NodeKind::Text(css.to_owned()), Vec::new());
    dom.append_child(style_slot, text_slot);
    dom.append_child(parent, style_slot);
}

/// Wrap external stylesheet CSS in `@media <query> { ... }` when every matching
/// `<link rel="stylesheet" href="...">` element restricts its media attribute.
pub(super) fn wrap_stylesheet_media_query(
    dom: &SlabDom,
    base_url: &str,
    raw_url: &str,
    css: &str,
) -> Option<String> {
    let resolved = super::subresource_ingest::resolve_url_against_base(base_url, raw_url);
    let mut media_queries = Vec::new();
    let mut matched = false;
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link")) {
            continue;
        }
        if !is_stylesheet_rel(slot.attr("rel")) {
            continue;
        }
        let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if href != raw_url
            && super::subresource_ingest::resolve_url_against_base(base_url, href) != resolved
        {
            continue;
        }
        matched = true;
        let media = slot.attr("media").map(str::trim).unwrap_or("");
        if media.is_empty() || media.eq_ignore_ascii_case("all") {
            return None;
        }
        if !media_queries
            .iter()
            .any(|m: &String| m.eq_ignore_ascii_case(media))
        {
            media_queries.push(media.to_owned());
        }
    }
    if !matched || media_queries.is_empty() {
        return None;
    }
    let query = media_queries.join(", ");
    Some(format!("@media {query} {{\n{css}\n}}"))
}

fn find_element_slot(dom: &SlabDom, tag: &str) -> Option<u32> {
    dom.iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .map(|slot| slot.slot_index)
}

pub(super) use super::frame_font::primary_document_font_style;

pub(super) use super::frame_state_scripts::{
    SubresourceKind, apply_isolated_scripts_to_frame, apply_script_to_frame,
    apply_script_to_frame_with_current, apply_turn_side_effects, classify_subresource,
    dispatch_dom_event_to_frame, is_module_script_url, parse_fetch_subresource_meta,
    replay_document_scripts, target_frame_id,
};
