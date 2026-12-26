//! Navigation commit helper updating a [`FrameState`] for a new document.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::error::CoreEngineError;
use crate::js::ImportMap;
use crate::pdf_viewer::{is_pdf_bytes, parse_pdf_document, render_pdf_viewer_html};

use super::bench::PendingScriptEntry;
use super::frame_state::{BuiltDocumentState, FrameState};
use super::subresource_ingest::resolve_url_against_base;

pub(super) fn resolve_navigation_html<'a>(
    url: &str,
    raw: &'a str,
) -> Result<Cow<'a, str>, CoreEngineError> {
    if is_pdf_bytes(raw.as_bytes()) {
        let summary = parse_pdf_document(raw.as_bytes())?;
        return Ok(Cow::Owned(render_pdf_viewer_html(&summary, url)));
    }
    Ok(Cow::Borrowed(raw))
}

pub(super) struct NavigationCommit<'a> {
    pub(super) tab_id: u64,
    pub(super) origin_id: u64,
    pub(super) url: &'a str,
    pub(super) built: BuiltDocumentState,
    pub(super) pending_fetch_urls: HashSet<(String, String, String, String)>,
    pub(super) pending_script_urls: HashSet<String>,
    pub(super) pending_script_order: Vec<PendingScriptEntry>,
    pub(super) module_script_urls: HashSet<String>,
    pub(super) import_map: Arc<ImportMap>,
    pub(super) lifecycle_dispatched: bool,
    pub(super) seen_subresource_urls: HashSet<String>,
    pub(super) overflow_subresources: Vec<WireSubresourceHint>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
    pub(super) session_storage: HashMap<String, String>,
}

/// Derive the schemeful site (`<scheme>://<eTLD+1>`) for storage partitioning and `window.name`.
pub(super) fn schemeful_site(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return "null".to_owned();
    };
    let Some(host_str) = parsed.host_str() else {
        return "null".to_owned();
    };
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = host_str.trim_end_matches('.').to_ascii_lowercase();
    let is_ip = matches!(parsed.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)));
    if is_ip || host == "localhost" || !host.contains('.') {
        return format!("{scheme}://{host}");
    }
    let registrable = registrable_domain_basic(&host);
    format!("{scheme}://{registrable}")
}

fn registrable_domain_basic(host: &str) -> &str {
    const MULTI_LABEL_SUFFIXES: &[&str] = &[
        "co.uk", "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au", "co.jp", "ne.jp",
        "or.jp", "co.nz", "co.in", "com.br", "com.cn", "com.sg", "com.my",
    ];
    let mut labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return host;
    }
    let tail2 = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    let take = if MULTI_LABEL_SUFFIXES.contains(&tail2.as_str()) {
        3
    } else {
        2
    };
    if labels.len() <= take {
        return host;
    }
    let drop_count = labels.len() - take;
    labels.drain(..drop_count);
    let suffix_len: usize = labels.iter().map(|l| l.len()).sum::<usize>() + labels.len() - 1;
    host.get(host.len() - suffix_len..).unwrap_or(host)
}

pub(super) fn apply_child_storage_header(
    store: &mut HashMap<(String, String), HashMap<String, String>>,
    headers: &[(String, String)],
    top_url: &str,
    child_url: &str,
) {
    let Some(seed_json) = headers.iter().find_map(|(k, v)| {
        k.eq_ignore_ascii_case("x-axp-child-storage")
            .then_some(v.as_str())
    }) else {
        return;
    };
    let Ok(entries) = serde_json::from_str::<Vec<(String, String)>>(seed_json) else {
        return;
    };
    let child_origin = super::frame_state::normalized_origin(child_url);
    if child_origin == "null" {
        return;
    }
    let map = store
        .entry((schemeful_site(top_url), child_origin))
        .or_default();
    merge_local_storage_seed(map, entries);
}

pub(super) fn merge_local_storage_seed(
    map: &mut HashMap<String, String>,
    seed: Vec<(String, String)>,
) {
    for (key, value) in seed {
        if !key.starts_with("\0axp_cookie")
            && map.len() >= axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES
            && !map.contains_key(&key)
        {
            continue;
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
        if !key.starts_with("\0axp_cookie") && before.get(key) != Some(val) {
            writes.push((key.clone(), Some(val.clone())));
        }
    }
    for key in before.keys() {
        if !key.starts_with("\0axp_cookie") && !after.contains_key(key) {
            writes.push((key.clone(), None));
        }
    }
    writes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    writes.truncate(axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES);
    writes
}

pub(super) fn commit_navigation_frame(frame: &mut FrameState, commit: NavigationCommit<'_>) {
    frame.tab_id = commit.tab_id;
    frame.origin_id = commit.origin_id;
    frame.document_epoch = frame.document_epoch.saturating_add(1);
    if commit.built.js_actor.is_none() {
        frame.reset_js_realm();
    }
    frame.js_actor = commit.built.js_actor;
    frame.pending_navigation = commit.built.pending_navigation;
    frame.cosmetic_selectors.clear();
    frame.url = commit.url.to_owned();
    frame.mutation_seq = 1;
    frame.cursor = frame.cursor.saturating_add(1);
    frame.dom = commit.built.dom;
    frame.styles = commit.built.styles;
    frame.layout = commit.built.layout;
    frame.styles_dirty = false;
    frame.layout_dirty = false;
    frame.layout_partial = false;
    frame.viewport = commit.built.viewport;
    frame.ime_events.clear();
    frame.ime_seq = 0;
    frame.ime_cancelled = false;
    frame.focused_slot = None;
    frame.hovered_slot = None;
    frame.pointer_down_slot = None;
    frame.video_frames.clear();
    frame.canvas_frames = commit.built.canvas_frames;
    frame.first_script_error = commit.built.last_script_error.clone();
    frame.last_script_error = commit.built.last_script_error;
    frame.console_logs = commit.built.console_logs;
    frame.console_errors = commit.built.console_errors;
    frame.unhandled_rejections = commit.built.unhandled_rejections;
    frame.layout_us = commit.built.layout_us;
    frame.paint_us = 0;
    frame.script_us = commit.built.script_us;
    frame.last_frame_bytes = 0;
    frame.pending_fetch_urls = commit.pending_fetch_urls;
    Arc::make_mut(&mut frame.module_sources).clear();
    frame.module_script_urls = commit.module_script_urls;
    frame.pending_script_urls = commit.pending_script_urls;
    frame.failed_script_urls.clear();
    frame.pending_script_order = commit.pending_script_order;
    frame.script_sources.clear();
    frame.import_map = commit.import_map;
    frame.lifecycle_dispatched = commit.lifecycle_dispatched;
    frame.seen_subresource_urls = commit.seen_subresource_urls;
    frame.completed_script_slots.clear();
    frame.executed_script_slots.clear();
    frame.pending_tick_subresources = commit.overflow_subresources;
    frame.pending_cancelled_fetch_ids.clear();
    frame.pending_cookie_writes.clear();
    frame.pending_child_storage_writes.clear();
    frame.pending_cookie_sync = None;
    frame.child_frames = commit.built.child_frames;
    frame.frame_tree = commit.built.frame_tree;
    frame.focused_frame_id = None;
    frame.last_pointer_xy = None;
    frame.agent_pool = super::agent_pool::AgentPool::new();
    frame.port_table = super::port_table::MessagePortTable::new();
    frame.pending_iframes.clear();
    frame.initial_html = commit.initial_html;
    frame.replay_local_storage = commit.replay_local_storage;
    frame.replay_session_storage = commit.replay_session_storage;
    frame.session_storage = commit.session_storage;
}

pub(super) fn append_module_url_hints(
    subresources: &mut Vec<WireSubresourceHint>,
    base_url: &str,
    module_urls: &HashSet<String>,
    max_hints: usize,
) {
    if module_urls.is_empty() || subresources.len() >= max_hints {
        return;
    }
    let mut sorted: Vec<&String> = module_urls.iter().collect();
    sorted.sort();
    for mod_url in sorted {
        if subresources.len() >= max_hints {
            break;
        }
        let already_present = subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && (h.raw_url == *mod_url
                    || resolve_url_against_base(base_url, &h.raw_url) == *mod_url)
        });
        if !already_present {
            subresources.push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                mod_url.clone(),
            ));
        }
    }
}

pub(super) fn filter_pending_script_order(
    entries: Vec<PendingScriptEntry>,
    defer_scripts: bool,
    keep_modules: bool,
) -> Vec<PendingScriptEntry> {
    if defer_scripts {
        return entries;
    }
    entries
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                PendingScriptEntry::ExternalClassic { .. }
                    | PendingScriptEntry::ExternalDefer { .. }
                    | PendingScriptEntry::ExternalModule { .. }
            ) || (keep_modules
                && matches!(
                    e,
                    PendingScriptEntry::InlineModule(_) | PendingScriptEntry::ImportMap(_)
                ))
        })
        .collect()
}
