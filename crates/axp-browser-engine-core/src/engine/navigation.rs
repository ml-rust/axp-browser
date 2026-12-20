//! Navigation commit helper updating a [`FrameState`] for a new document.

use std::collections::{HashMap, HashSet};

use super::frame_state::{BuiltDocumentState, FrameState};

pub(super) struct NavigationCommit<'a> {
    pub(super) tab_id: u64,
    pub(super) origin_id: u64,
    pub(super) url: &'a str,
    pub(super) built: BuiltDocumentState,
    pub(super) pending_fetch_urls: HashSet<(String, String, String, String)>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
    pub(super) session_storage: HashMap<String, String>,
}

pub(super) fn commit_navigation_frame(frame: &mut FrameState, commit: NavigationCommit<'_>) {
    frame.tab_id = commit.tab_id;
    frame.origin_id = commit.origin_id;
    frame.document_epoch = frame.document_epoch.saturating_add(1);
    frame.reset_js_realm();
    frame.js_actor = commit.built.js_actor;
    frame.cosmetic_selectors.clear();
    frame.url = commit.url.to_owned();
    frame.mutation_seq = 1;
    frame.cursor = frame.cursor.saturating_add(1);
    frame.dom = commit.built.dom;
    frame.styles = commit.built.styles;
    frame.layout = commit.built.layout;
    frame.viewport = commit.built.viewport;
    frame.ime_events.clear();
    frame.ime_seq = 0;
    frame.ime_cancelled = false;
    frame.focused_slot = None;
    frame.hovered_slot = None;
    frame.pointer_down_slot = None;
    frame.canvas_frames = commit.built.canvas_frames;
    frame.last_script_error = commit.built.last_script_error;
    frame.console_logs = commit.built.console_logs;
    frame.layout_us = commit.built.layout_us;
    frame.paint_us = 0;
    frame.script_us = commit.built.script_us;
    frame.last_frame_bytes = 0;
    frame.pending_fetch_urls = commit.pending_fetch_urls;
    frame.module_sources.clear();
    frame.initial_html = commit.initial_html;
    frame.replay_local_storage = commit.replay_local_storage;
    frame.replay_session_storage = commit.replay_session_storage;
    frame.session_storage = commit.session_storage;
}
