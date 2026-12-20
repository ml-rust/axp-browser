//! Per-frame document, layout, and IME trace state for [`super::CoreRenderer`].

use std::collections::{HashMap, HashSet};

use axp_browser_ipc::{
    MAX_LOCAL_STORAGE_WRITES, MAX_SUBRESOURCE_HINTS, WireCredentialsMode, WireSubresourceHint,
    WireSubresourceKind, fnv1a_64_hex,
};
use url::Url;

pub(super) use super::ime::ImeTraceEvent;
use crate::css::{MediaEnv, StyleMap, compute_styles, compute_styles_with_cosmetic};
use crate::dom::{NodeKind, NodeSlot, SlabDom, parse_html_chunked};
use crate::error::CoreEngineError;
use crate::js::{
    FarblingSeed, JsFetchResponse, JsLimits, JsPendingFetch, JsRealmActor, JsRunOutcome,
    ModuleFetchResponse, RafMode, TurnState, collect_script_items,
};
use crate::layout::{LayoutTree, Viewport, compute_layout};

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
    pub(super) viewport: Viewport,
    pub(super) ime_events: Vec<ImeTraceEvent>,
    pub(super) ime_seq: u64,
    pub(super) ime_cancelled: bool,
    pub(super) focused_slot: Option<(u32, u32)>,
    pub(super) pointer_down_slot: Option<(u32, u32)>,
    pub(super) last_script_error: Option<String>,
    pub(super) console_logs: Vec<String>,
    pub(super) layout_us: u32,
    pub(super) paint_us: u32,
    pub(super) script_us: u32,
    pub(super) last_frame_bytes: u64,
    pub(super) pending_fetch_urls: HashSet<(String, String, String, String)>,
    pub(super) module_sources: HashMap<String, ModuleFetchResponse>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
    pub(super) session_storage: HashMap<String, String>,
    pub(super) js_raf_mode: RafMode,
    pub(super) js_farbling_seed: Option<FarblingSeed>,
    pub(super) js_epoch: u64,
    pub(super) js_actor: Option<JsRealmActor>,
    pub(super) cosmetic_selectors: Vec<String>,
}

impl FrameState {
    pub(super) fn reset_js_realm(&mut self) {
        self.js_epoch = self.document_epoch;
        if let Some(actor) = self.js_actor.as_mut() {
            actor.reset_epoch(self.document_epoch);
        }
    }
}

pub(super) fn normalized_origin(url: &str) -> String {
    Url::parse(url)
        .map(|parsed| parsed.origin().ascii_serialization())
        .unwrap_or_else(|_| "null".to_owned())
}

pub(super) fn merge_local_storage_seed(
    map: &mut HashMap<String, String>,
    seed: Vec<(String, String)>,
) {
    for (key, value) in seed {
        if map.len() >= MAX_LOCAL_STORAGE_WRITES && !map.contains_key(&key) {
            break;
        }
        map.insert(key, value);
    }
}

pub(super) fn diff_local_storage(
    before: &HashMap<String, String>,
    after: &HashMap<String, String>,
) -> Vec<(String, Option<String>)> {
    let mut writes = Vec::new();
    for (key, val) in after {
        if before.get(key) != Some(val) {
            writes.push((key.clone(), Some(val.clone())));
        }
    }
    for key in before.keys() {
        if !after.contains_key(key) {
            writes.push((key.clone(), None));
        }
    }
    writes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    writes.truncate(MAX_LOCAL_STORAGE_WRITES);
    writes
}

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
    pub(super) layout_us: u32,
    pub(super) script_us: u32,
    pub(super) pending_fetches: Vec<JsPendingFetch>,
    pub(super) js_actor: Option<JsRealmActor>,
}

pub(super) fn build_document_state(
    url: &str,
    html: &str,
    document_epoch: u64,
    local_storage: &mut HashMap<String, String>,
    session_storage: &mut HashMap<String, String>,
) -> BuiltDocumentState {
    let mut dom = parse_html_chunked(html);
    let mut viewport = Viewport::default();
    let has_scripts = !collect_script_items(&dom).is_empty();
    let script_start = std::time::Instant::now();
    let (outcome, last_script_error, js_actor) = if has_scripts {
        let mut actor = JsRealmActor::new(document_epoch);
        let turn_state = TurnState {
            dom: std::mem::take(&mut dom),
            local_storage: std::mem::take(local_storage),
            session_storage: std::mem::take(session_storage),
        };
        let (returned, outcome, err) = actor.eval_document_scripts(
            turn_state,
            JsLimits::default(),
            Some(url.to_owned()),
            Some(0),
            HashMap::new(),
            HashMap::new(),
            RafMode::default(),
            None,
        );
        dom = returned.dom;
        *local_storage = returned.local_storage;
        *session_storage = returned.session_storage;
        (outcome, err.map(|e| e.to_string()), Some(actor))
    } else {
        (JsRunOutcome::default(), None, None)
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
    let styles = compute_styles(&dom);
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
        layout_us,
        script_us,
        pending_fetches: outcome.pending_fetches,
        js_actor,
    }
}

pub(super) use super::ime::{record_ime_cancel, record_ime_sequence};

pub(super) fn discover_subresource_hints(dom: &SlabDom) -> Vec<WireSubresourceHint> {
    let mut hints: Vec<WireSubresourceHint> = Vec::new();
    for slot in dom.iter_slots() {
        let Some((kind, raw_url)) = slot_subresource_hint(slot) else {
            continue;
        };
        let trimmed = raw_url.trim();
        if trimmed.is_empty() || is_data_url(trimmed) {
            continue;
        }
        if hints
            .iter()
            .any(|hint| hint.kind == kind && hint.raw_url == trimmed)
        {
            continue;
        }
        hints.push(WireSubresourceHint::get(kind, trimmed.to_owned()));
        if hints.len() >= MAX_SUBRESOURCE_HINTS {
            break;
        }
    }
    hints
}

pub(super) fn append_pending_fetch_hints(
    hints: &mut Vec<WireSubresourceHint>,
    pending_fetches: &[JsPendingFetch],
) {
    for pf in pending_fetches {
        if hints.len() >= MAX_SUBRESOURCE_HINTS {
            break;
        }
        let trimmed = pf.url.trim();
        if trimmed.is_empty() || is_data_url(trimmed) {
            continue;
        }
        if hints.iter().any(|hint| {
            hint.kind == WireSubresourceKind::Fetch
                && hint.raw_url == trimmed
                && hint.method.as_deref() == Some(pf.method.as_str())
                && hint.body == pf.body
                && hint.credentials == pf.credentials
        }) {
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
        });
    }
}

fn slot_subresource_hint(slot: &NodeSlot) -> Option<(WireSubresourceKind, &str)> {
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("img") {
        return slot
            .attr("src")
            .map(|url| (WireSubresourceKind::Image, url));
    }
    if tag.eq_ignore_ascii_case("link") && is_stylesheet_rel(slot.attr("rel")) {
        return slot
            .attr("href")
            .map(|url| (WireSubresourceKind::Stylesheet, url));
    }
    if tag.eq_ignore_ascii_case("script") {
        return slot
            .attr("src")
            .map(|url| (WireSubresourceKind::Script, url));
    }
    None
}

fn is_stylesheet_rel(rel: Option<&str>) -> bool {
    rel.is_some_and(|value| {
        value
            .split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case("stylesheet"))
    })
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

fn find_element_slot(dom: &SlabDom, tag: &str) -> Option<u32> {
    dom.iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .map(|slot| slot.slot_index)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DocumentFontStyle {
    pub(super) family: Option<String>,
    pub(super) weight: u16,
    pub(super) italic: bool,
}

#[derive(Debug, Default)]
struct PartialFontStyle {
    family: Option<String>,
    weight: Option<u16>,
    italic: Option<bool>,
}

impl PartialFontStyle {
    fn fill_from(&mut self, fallback: Self) {
        if self.family.is_none() {
            self.family = fallback.family;
        }
        if self.weight.is_none() {
            self.weight = fallback.weight;
        }
        if self.italic.is_none() {
            self.italic = fallback.italic;
        }
    }
}

pub(super) fn primary_document_font_style(dom: &SlabDom) -> DocumentFontStyle {
    let mut style = element_inline_font_style(dom, "body");
    style.fill_from(stylesheet_font_style(dom, "body"));
    style.fill_from(element_inline_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, ":root"));
    DocumentFontStyle {
        family: style.family,
        weight: style.weight.unwrap_or(400),
        italic: style.italic.unwrap_or(false),
    }
}

fn element_inline_font_style(dom: &SlabDom, tag: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    if let Some(decls) = dom
        .iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .and_then(|slot| slot.attr("style"))
    {
        extract_font_decls(decls, &mut out);
    }
    out
}

fn stylesheet_font_style(dom: &SlabDom, target_selector: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            continue;
        }
        let css = dom.text_content(slot.slot_index);
        extract_rule_font_style(&css, target_selector, &mut out);
    }
    out
}

fn extract_rule_font_style(css: &str, target_selector: &str, out: &mut PartialFontStyle) {
    let mut rest = css;
    while let Some((prelude, after_open)) = rest.split_once('{') {
        let Some((body, after_close)) = after_open.split_once('}') else {
            break;
        };
        rest = after_close;
        let matches_target = prelude
            .split(',')
            .any(|sel| sel.trim().eq_ignore_ascii_case(target_selector));
        if matches_target {
            extract_font_decls(body, out);
        }
    }
}

fn extract_font_decls(decls: &str, out: &mut PartialFontStyle) {
    for decl in decls.split(';') {
        let Some((prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        if prop.eq_ignore_ascii_case("font-family") {
            if let Some(family) = parse_primary_font_family(raw_val) {
                out.family = Some(family);
            }
        } else if prop.eq_ignore_ascii_case("font-weight") {
            if let Some(weight) = parse_font_weight(raw_val) {
                out.weight = Some(weight);
            }
        } else if prop.eq_ignore_ascii_case("font-style")
            && let Some(italic) = parse_font_style(raw_val)
        {
            out.italic = Some(italic);
        }
    }
}

fn parse_primary_font_family(raw_val: &str) -> Option<String> {
    let without_important = strip_css_important(raw_val.trim());
    let first = without_important.split(',').next()?.trim();
    let unquoted = first
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| first.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(first)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = strip_css_important(raw_val.trim()).trim();
    if value.eq_ignore_ascii_case("bold") || value.eq_ignore_ascii_case("bolder") {
        return Some(700);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if value.eq_ignore_ascii_case("lighter") {
        return Some(300);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|weight| (100..=900).contains(weight))
}

fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = strip_css_important(raw_val.trim())
        .split_ascii_whitespace()
        .next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

fn strip_css_important(value: &str) -> &str {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
    {
        return before.trim_end();
    }
    trimmed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubresourceKind {
    Image,
    Stylesheet,
    Script,
    Fetch,
}

pub(super) fn classify_subresource(headers: &[(String, String)]) -> Option<SubresourceKind> {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("x-axp-kind") {
            continue;
        }
        let kind = value.trim();
        if kind.eq_ignore_ascii_case("image") {
            return Some(SubresourceKind::Image);
        }
        if kind.eq_ignore_ascii_case("stylesheet") {
            return Some(SubresourceKind::Stylesheet);
        }
        if kind.eq_ignore_ascii_case("script") {
            return Some(SubresourceKind::Script);
        }
        if kind.eq_ignore_ascii_case("fetch") {
            return Some(SubresourceKind::Fetch);
        }
    }
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        let media = value
            .split(';')
            .next()
            .unwrap_or(value)
            .trim()
            .to_ascii_lowercase();
        if media.starts_with("image/") {
            return Some(SubresourceKind::Image);
        }
        if media == "text/css" {
            return Some(SubresourceKind::Stylesheet);
        }
        if media.contains("javascript") || media.contains("ecmascript") {
            return Some(SubresourceKind::Script);
        }
    }
    None
}

pub(super) struct FetchSubresourceMeta {
    pub(super) url: String,
    pub(super) method: String,
    pub(super) body_hash: String,
    pub(super) credentials: String,
    pub(super) timed_out: bool,
}

pub(super) fn parse_fetch_subresource_meta(
    headers: &[(String, String)],
) -> Option<FetchSubresourceMeta> {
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
                .then(|| WireCredentialsMode::from_header_str(trimmed))
        })
        .unwrap_or(WireCredentialsMode::SameOrigin)
        .as_header_str()
        .to_owned();
    let timed_out = headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("x-axp-timeout") && value.trim() == "1");
    Some(FetchSubresourceMeta {
        url,
        method,
        body_hash,
        credentials,
        timed_out,
    })
}

pub(super) fn is_module_script_url(dom: &SlabDom, base_url: &str, script_url: &str) -> bool {
    let base = Url::parse(base_url).ok();
    dom.iter_slots().any(|slot| {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            return false;
        }
        let is_module = slot
            .attr("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("module"));
        if !is_module {
            return false;
        }
        let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if src == script_url {
            return true;
        }
        base.as_ref()
            .and_then(|b| b.join(src).ok())
            .is_some_and(|resolved| resolved.as_str() == script_url)
    })
}

pub(super) fn target_frame_id(headers: &[(String, String)], fallback: Option<u64>) -> Option<u64> {
    headers
        .iter()
        .find_map(|(name, value)| {
            name.eq_ignore_ascii_case("x-axp-frame-id")
                .then(|| value.trim().parse::<u64>().ok())
                .flatten()
        })
        .or(fallback)
}

pub(super) fn replay_document_scripts(
    frame: &mut FrameState,
    html: &str,
    fetch_cache: &HashMap<(String, String, String, String), JsFetchResponse>,
    local_storage: &mut HashMap<String, String>,
) {
    let mut dom = parse_html_chunked(html);
    if let Some(saved_local) = frame.replay_local_storage.take() {
        *local_storage = saved_local;
    }
    if let Some(saved_session) = frame.replay_session_storage.take() {
        frame.session_storage = saved_session;
    }
    let (outcome, err, next_actor) = if !collect_script_items(&dom).is_empty() {
        let mut actor = JsRealmActor::new(frame.document_epoch);
        let turn_state = TurnState {
            dom,
            local_storage: std::mem::take(local_storage),
            session_storage: std::mem::take(&mut frame.session_storage),
        };
        let (returned, outcome, err) = actor.eval_document_scripts(
            turn_state,
            JsLimits::default(),
            Some(frame.url.clone()),
            Some(0),
            fetch_cache.clone(),
            frame.module_sources.clone(),
            frame.js_raf_mode,
            frame.js_farbling_seed,
        );
        dom = returned.dom;
        *local_storage = returned.local_storage;
        frame.session_storage = returned.session_storage;
        (outcome, err, Some(actor))
    } else {
        (JsRunOutcome::default(), None, None)
    };
    frame.js_actor = next_actor;
    if let Some((x, y)) = outcome.scroll_to {
        frame.viewport.scroll_x = x.max(0.0);
        frame.viewport.scroll_y = y.max(0.0);
    }
    frame.last_script_error = err.map(|e| e.to_string());
    frame.dom = dom;
    frame.styles =
        compute_styles_with_cosmetic(&frame.dom, &MediaEnv::default(), &frame.cosmetic_selectors);
    frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
}

pub(super) fn apply_script_to_frame(
    frame: &mut FrameState,
    source: &str,
    fetch_cache: &HashMap<(String, String, String, String), JsFetchResponse>,
    local_storage: &mut HashMap<String, String>,
) -> Result<JsRunOutcome, CoreEngineError> {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = frame.module_sources.clone();
    let turn_state = TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(&mut frame.session_storage),
    };
    let actor = frame
        .js_actor
        .get_or_insert_with(|| JsRealmActor::new(epoch));
    let (returned, result) = actor.eval_script(
        turn_state,
        source.to_owned(),
        JsLimits::default(),
        Some(url),
        fetch_cache.clone(),
        module_sources,
        raf_mode,
        farbling_seed,
    );
    frame.dom = returned.dom;
    *local_storage = returned.local_storage;
    frame.session_storage = returned.session_storage;
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            frame.last_script_error = Some(error.to_string());
            return Err(error);
        }
    };
    apply_turn_side_effects(frame, &outcome);
    Ok(outcome)
}

/// Dispatch a DOM event to `frame.js_actor` and return whether `preventDefault()` was called.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dom_event_to_frame(
    frame: &mut FrameState,
    target_slot: u32,
    target_gen: u32,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    fetch_cache: &HashMap<(String, String, String, String), JsFetchResponse>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    let Some(actor) = frame.js_actor.as_mut() else {
        return false;
    };
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let turn_state = TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(&mut frame.session_storage),
    };
    let (returned, result) = actor.dispatch_dom_event(
        turn_state,
        target_slot,
        target_gen,
        event_type.to_owned(),
        bubbles,
        cancelable,
        key.map(str::to_owned),
        JsLimits::default(),
        Some(url),
        fetch_cache.clone(),
        raf_mode,
        farbling_seed,
    );
    frame.dom = returned.dom;
    *local_storage = returned.local_storage;
    frame.session_storage = returned.session_storage;
    match result {
        Ok(outcome) => {
            apply_turn_side_effects(frame, &outcome);
            outcome.default_prevented
        }
        Err(error) => {
            frame.last_script_error = Some(error.to_string());
            false
        }
    }
}

fn elapsed_us(start: std::time::Instant) -> u32 {
    u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX)
}

const MAX_CONSOLE_LOGS: usize = 256;

fn apply_turn_side_effects(frame: &mut FrameState, outcome: &JsRunOutcome) {
    if !outcome.console_logs.is_empty() {
        frame
            .console_logs
            .extend(outcome.console_logs.iter().cloned());
        if frame.console_logs.len() > MAX_CONSOLE_LOGS {
            let excess = frame.console_logs.len() - MAX_CONSOLE_LOGS;
            frame.console_logs.drain(..excess);
        }
    }
    if let Some((x, y)) = outcome.scroll_to {
        frame.viewport.scroll_x = x.max(0.0);
        frame.viewport.scroll_y = y.max(0.0);
    }
    if outcome.dom_mutated || outcome.scroll_to.is_some() {
        frame.styles = compute_styles_with_cosmetic(
            &frame.dom,
            &MediaEnv::default(),
            &frame.cosmetic_selectors,
        );
        frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
    }
}
