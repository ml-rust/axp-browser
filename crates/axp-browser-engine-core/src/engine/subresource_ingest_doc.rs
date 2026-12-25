//! Document (iframe) subresource ingestion and pending iframe finalization for [`CoreRenderer`].

use std::sync::Arc;

use crate::dom::parse_html_chunked;
use crate::subresource::CompletedSubresource;

use super::frame_state::{diff_local_storage, normalized_origin, target_frame_id};
use super::iframe_ingest::{collect_iframe_scripts, run_same_origin_iframe_turn};
use super::renderer::CoreRenderer;
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};

impl CoreRenderer {
    pub(super) fn ingest_document_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let html = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let Some(raw_url) = super::bench_subresources::subresource_url_header(&completed.headers)
        else {
            return Vec::new();
        };
        let final_url_header = completed.headers.iter().find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-final-url")
                .then(|| v.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
        let resolved_url = resolve_url_against_base(&frame.url, &raw_url);
        let effective_base_url = final_url_header.unwrap_or_else(|| resolved_url.clone());
        let top_url = frame.url.clone();
        super::navigation::apply_child_storage_header(
            &mut self.local_storage_by_origin,
            &completed.headers,
            &top_url,
            &effective_base_url,
        );
        let resolved_no_frag = strip_url_fragment(&resolved_url);
        let raw_no_frag = strip_url_fragment(&raw_url);
        let matching_slots = super::iframe_ingest::collect_matching_iframe_slots(
            frame,
            resolved_no_frag,
            raw_no_frag,
        );

        if completed
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-axp-replace-crashed") && v.trim() == "1")
        {
            super::iframe_ingest::replace_crashed_iframe_slots(
                frame,
                &matching_slots,
                &effective_base_url,
                html,
            );
            return Vec::new();
        }
        if let Some(oopif_fid) = completed.headers.iter().find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-frame-id")
                .then(|| v.trim().parse::<u64>().ok())
                .flatten()
        }) {
            attach_oopif_remote_child(
                frame,
                &completed.headers,
                &matching_slots,
                oopif_fid,
                &effective_base_url,
            );
            return Vec::new();
        }
        let effective_no_frag = strip_url_fragment(&effective_base_url);
        super::iframe_ingest::register_matching_iframe_slots(
            frame,
            matching_slots,
            html,
            resolved_no_frag,
            effective_no_frag,
            &effective_base_url,
            max_hints,
        );
        let matching_agent_slots = super::agent_routing::match_agent_iframe_slots(
            &mut frame.agent_pool,
            resolved_no_frag,
            raw_no_frag,
        );
        let mut writes = self.try_finalize_pending_iframes(frame_id);
        if !matching_agent_slots.is_empty() {
            writes.extend(self.finalize_matching_agent_slots(
                frame_id,
                matching_agent_slots,
                &effective_base_url,
                html,
            ));
        }
        writes
    }

    fn finalize_matching_agent_slots(
        &mut self,
        frame_id: u64,
        matching_agent_slots: Vec<(u64, u32, u32, String, Option<String>)>,
        effective_base_url: &str,
        html: &str,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let top_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let before_ls = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        for (parent_fid, iframe_slot, generation, slot_resolved, sandbox_attr) in
            matching_agent_slots
        {
            let effective_url = if !effective_base_url.contains('#')
                && let Some(frag_idx) = slot_resolved.find('#')
            {
                format!("{effective_base_url}{}", &slot_resolved[frag_idx..])
            } else {
                effective_base_url.to_owned()
            };
            let (opaque_origin, allow_scripts) =
                crate::js::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
            let child_dom = parse_html_chunked(html);
            super::agent_routing::finalize_nested_agent_iframe(
                frame,
                parent_fid,
                iframe_slot,
                generation,
                &effective_url,
                child_dom,
                opaque_origin,
                allow_scripts,
                limits,
                &fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let after_ls = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }

    pub(super) fn try_finalize_pending_iframes(
        &mut self,
        frame_id: u64,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let mut ready_slots: Vec<u32> = frame
            .pending_iframes
            .iter()
            .filter_map(|(&slot, p)| p.pending_script_urls.is_empty().then_some(slot))
            .collect();
        if ready_slots.is_empty() {
            return Vec::new();
        }
        ready_slots.sort_unstable();
        let top_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let before_storage = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        let fetch_cache = Arc::clone(&self.fetch_cache);

        for iframe_slot in ready_slots {
            self.finalize_one_pending_iframe(frame_id, iframe_slot, &top_key, limits, &fetch_cache);
        }
        let after_storage = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_storage, &after_storage)
    }

    fn finalize_one_pending_iframe(
        &mut self,
        frame_id: u64,
        iframe_slot: u32,
        top_key: &(String, String),
        limits: crate::js::JsLimits,
        fetch_cache: &Arc<crate::js::FetchCacheMap>,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let Some(pending) = frame.pending_iframes.remove(&iframe_slot) else {
            return;
        };
        let still_live = frame
            .dom
            .get_checked(iframe_slot, pending.generation)
            .is_some()
            && frame.dom.is_connected(iframe_slot);
        if !still_live {
            frame.child_frames.remove(&iframe_slot);
            return;
        }
        let iframe_url = pending.resolved_url.clone();
        let (classic_scripts, module_entries) =
            collect_iframe_scripts(frame, &iframe_url, pending.pending_script_order);
        let (opaque_origin, allow_scripts) = frame
            .child_frames
            .get(&iframe_slot)
            .map_or((false, true), |c| (c.opaque_origin, c.allow_scripts));
        if let Some(child) = frame.child_frames.get_mut(&iframe_slot) {
            child.loaded = true;
            child.url = pending.resolved_url;
        }
        if super::agent_routing::finalize_cross_origin_iframe(
            frame,
            iframe_slot,
            pending.generation,
            &iframe_url,
            opaque_origin,
            allow_scripts,
            classic_scripts.clone(),
            module_entries.clone(),
            limits,
            fetch_cache,
            Arc::clone(&pending.import_map),
            &mut self.local_storage_by_origin,
            &mut self.pending_fetch_meta,
        )
        .is_some()
        {
            return;
        }
        let local_storage = self
            .local_storage_by_origin
            .entry(top_key.clone())
            .or_default();
        let outcome = run_same_origin_iframe_turn(
            frame,
            local_storage,
            iframe_slot,
            pending.generation,
            classic_scripts,
            module_entries,
            limits,
            fetch_cache,
            pending.import_map,
        );
        let mut outbound = outcome.outbound_agent_messages;
        if !outbound.is_empty() {
            super::agent_routing::drain_agent_messages(
                frame,
                &mut outbound,
                limits,
                fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let default_origin = normalized_origin(&frame.url);
        for pf in &outcome.pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.clone());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
    }
}

fn attach_oopif_remote_child(
    frame: &mut super::frame_state::FrameState,
    headers: &[(String, String)],
    matching_slots: &[(u32, u32, String, Option<String>)],
    oopif_fid: u64,
    effective_base_url: &str,
) {
    let oopif_origin = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-origin")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_else(|| normalized_origin(effective_base_url));
    let oopif_slot = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-slot")
                .then(|| v.trim().parse::<u32>().ok())
                .flatten()
        })
        .or_else(|| matching_slots.first().map(|s| s.0));
    if let Some(iframe_slot) = oopif_slot {
        let name = frame
            .dom
            .get(iframe_slot)
            .and_then(|n| n.attr("name"))
            .unwrap_or("")
            .to_owned();
        let parent_fid = frame.frame_tree.current_doc_frame_id();
        frame.child_frames.remove(&iframe_slot);
        frame.pending_iframes.remove(&iframe_slot);
        frame.frame_tree.attach_remote_child_frame(
            parent_fid,
            oopif_fid,
            iframe_slot,
            &name,
            effective_base_url,
            &oopif_origin,
        );
    }
}
