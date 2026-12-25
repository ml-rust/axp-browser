//! Same-origin-as-top grandchild (`A -> B -> A`) attachment inside `top_frame_id`'s
//! existing `FrameState` and `JsRealmActor`.

use std::sync::Arc;

use axp_browser_ipc::RendererToHost;

use crate::dom::parse_html_chunked;
use crate::error::CoreEngineError;

use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{
    apply_turn_side_effects, diff_local_storage, discover_subresource_hints, normalized_origin,
    schemeful_site,
};
use super::renderer::CoreRenderer;

fn collect_inline_scripts(
    manifest: &super::bench::ScriptManifest,
    url: &str,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut classic = Vec::new();
    let mut modules = Vec::new();
    for entry in &manifest.entries {
        match entry {
            super::bench::PendingScriptEntry::InlineClassic(src) => classic.push(src.clone()),
            super::bench::PendingScriptEntry::InlineModule(src) => {
                modules.push((url.to_owned(), src.clone()));
            }
            _ => {}
        }
    }
    if classic.len() > 1 {
        classic = vec![classic.join("\n;\n")];
    }
    (classic, modules)
}

#[allow(clippy::too_many_arguments)]
fn run_grandchild_scripts(
    frame: &mut super::frame_state::FrameState,
    local_doc_id: u32,
    classic_scripts: Vec<String>,
    module_entries: Vec<(String, String)>,
    import_map: crate::js::ImportMap,
    limits: crate::js::JsLimits,
    fetch_cache: Arc<super::frame_state::FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
    outbound: &mut Vec<super::agent_pool::CrossAgentMessage>,
) {
    let turn_state = take_turn_state(frame, local_storage);
    let top_url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::new(import_map);
    if let Some(actor) = frame.js_actor.as_mut() {
        let (returned, outcome, err) = actor.run_child_iframe(
            turn_state,
            local_doc_id,
            0,
            classic_scripts,
            module_entries,
            limits,
            Some(top_url),
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
        );
        restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        apply_turn_side_effects(frame, &outcome);
        outbound.extend(outcome.outbound_agent_messages);
    } else {
        restore_turn_state(frame, local_storage, turn_state);
    }
}

impl CoreRenderer {
    /// Open a same-origin-as-top grandchild (`A -> B -> A`) inside `top_frame_id`'s
    /// existing `FrameState` and `JsRealmActor` so `top` is synchronous and `parent` is remote.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_same_origin_grandchild_in_top(
        &mut self,
        tab_id: u64,
        child_frame_id: u64,
        parent_frame_id: u64,
        top_frame_id: u64,
        viewport_size: (u32, u32),
        referrer: &str,
        url: String,
        html: String,
    ) -> Result<RendererToHost, CoreEngineError> {
        let max_hints = self.max_subresource_hints();
        let limits = self.active_js_limits();
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let child_dom = parse_html_chunked(&html);
        let manifest = super::bench::collect_ordered_scripts(&child_dom, &url);
        let subresources = discover_subresource_hints(&child_dom, max_hints.saturating_mul(4));
        let (classic_scripts, module_entries) = collect_inline_scripts(&manifest, &url);
        let Some(frame) = self.frames.get_mut(&top_frame_id) else {
            return Err(CoreEngineError::UnknownFrame(top_frame_id));
        };
        let child_origin = normalized_origin(&url);
        let local_doc_id = frame.frame_tree.attach_child_under_frame_with_id(
            parent_frame_id,
            child_frame_id,
            0,
            "",
        );
        frame
            .frame_tree
            .update_navigation(child_frame_id, &url, &child_origin, false, true);
        frame
            .frame_tree
            .set_viewport_size(child_frame_id, viewport_size);
        frame.frame_tree.set_referrer(child_frame_id, referrer);
        frame
            .frame_tree
            .attach_local_doc(child_frame_id, local_doc_id);
        frame.child_frames.insert(
            local_doc_id,
            crate::js::ChildFrameDoc {
                dom: child_dom,
                url: url.clone(),
                generation: 0,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts: true,
                inherited_origin_url: None,
            },
        );
        let top_key = (schemeful_site(&frame.url), normalized_origin(&frame.url));
        let mut local_storage = self
            .local_storage_by_origin
            .remove(&top_key)
            .unwrap_or_default();
        let before_ls = local_storage.clone();
        let mut outbound = Vec::new();
        if frame.js_actor.is_some() {
            run_grandchild_scripts(
                frame,
                local_doc_id,
                classic_scripts,
                module_entries,
                manifest.import_map,
                limits,
                fetch_cache,
                &mut local_storage,
                &mut outbound,
            );
        }
        let local_storage_writes = diff_local_storage(&before_ls, &local_storage);
        self.local_storage_by_origin.insert(top_key, local_storage);
        if !outbound.is_empty() {
            super::agent_routing::drain_agent_messages(
                frame,
                &mut outbound,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let wire_outbound = std::mem::take(&mut frame.pending_cross_process_messages);
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id: top_frame_id,
            origin_id: frame.origin_id,
            document_epoch: frame.document_epoch,
            url,
            subresources,
            local_storage_writes,
            outbound_cross_process_messages: wire_outbound,
            idb_ops: std::mem::take(&mut frame.pending_idb_ops),
        })
    }
}
