//! Completed subresource ingestion (images, stylesheets, scripts, and `fetch()` replies)
//! for [`CoreRenderer`].

use std::sync::Arc;

use crate::js::JsFetchResponse;
use crate::subresource::CompletedSubresource;

use super::bench::is_tracked_script_url;
use super::frame_state::{
    SubresourceKind, append_external_stylesheet, apply_script_to_frame_with_current,
    classify_subresource, diff_local_storage, normalized_origin, parse_fetch_subresource_meta,
    replay_document_scripts, target_frame_id, wrap_stylesheet_media_query,
};
pub(super) use super::iframe_ingest::collect_iframe_missing_scripts;
use super::iframe_ingest::{mark_iframe_script_completed, register_ingested_script_source};
use super::renderer::CoreRenderer;
use super::subresource_ingest_helpers::{mark_script_slots_executed, should_block_script_response};

type SubresourceWrites = (
    Vec<(String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
);

impl CoreRenderer {
    pub(crate) fn ingest_completed_subresource(
        &mut self,
        completed: CompletedSubresource,
    ) -> SubresourceWrites {
        let frame_id_opt = target_frame_id(&completed.headers, self.last_active_frame_id);
        let has_cookie_sync = completed
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-axp-cookie-sync") && v.trim() == "1");
        if has_cookie_sync
            && let Some(fid) = frame_id_opt
            && let Some(frame) = self.frames.get_mut(&fid)
        {
            let lines: Vec<String> = completed
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("x-axp-cookie"))
                .map(|(_, v)| v.clone())
                .collect();
            frame.pending_cookie_sync = Some(lines);
        }
        let kind = classify_subresource(&completed.headers);
        let mut writes = match kind {
            Some(SubresourceKind::Fetch) => self.ingest_fetch_subresource(&completed),
            Some(SubresourceKind::Script) => self.ingest_script_subresource(&completed),
            Some(SubresourceKind::Image) => {
                self.ingest_image_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Font) => {
                self.ingest_font_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Stylesheet) => {
                self.ingest_stylesheet_subresource(&completed);
                Vec::new()
            }
            _ if !(200..300).contains(&completed.status) => Vec::new(),
            Some(SubresourceKind::Document) => self.ingest_document_subresource(&completed),
            None => Vec::new(),
        };
        let mut child_writes = Vec::new();
        if let Some(fid) = frame_id_opt
            && let Some(frame) = self.frames.get_mut(&fid)
        {
            for (idx, (doc_url, raw)) in std::mem::take(&mut frame.pending_cookie_writes)
                .into_iter()
                .enumerate()
            {
                writes.push((
                    format!("\0axp_cookie_w:{idx}"),
                    Some(format!("{doc_url}\t{raw}")),
                ));
            }
            child_writes = std::mem::take(&mut frame.pending_child_storage_writes);
        }
        (writes, child_writes)
    }

    fn ingest_fetch_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Some(meta) = parse_fetch_subresource_meta(&completed.headers) else {
            return Vec::new();
        };
        let body_bytes = Arc::new(completed.body.clone());
        let response_headers: Vec<(String, String)> = completed
            .headers
            .iter()
            .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("x-axp-"))
            .cloned()
            .collect();
        let frame_id_opt = target_frame_id(&completed.headers, self.last_active_frame_id);
        let fallback_origin = frame_id_opt
            .and_then(|fid| self.frames.get(&fid))
            .map(|f| normalized_origin(&f.url))
            .unwrap_or_default();
        let (cache_mode, req_headers, req_origin) = meta
            .request_id
            .and_then(|id| self.pending_fetch_meta.remove(&id))
            .unwrap_or((
                crate::js::FetchCacheMode::Default,
                Vec::new(),
                fallback_origin,
            ));
        let raw_resp = JsFetchResponse {
            status: completed.status,
            url: meta.url.clone(),
            headers: response_headers,
            body_bytes,
            timed_out: meta.timed_out,
        };
        let effective_resp = Arc::make_mut(&mut self.fetch_cache).apply_http_response(
            &req_origin,
            &meta.method,
            &meta.url,
            &meta.credentials,
            cache_mode,
            req_headers,
            &meta.cache_headers,
            raw_resp,
        );
        if let Some(req_id) = meta.request_id {
            Arc::make_mut(&mut self.fetch_cache).insert_by_id(req_id, effective_resp);
        } else if meta.method.eq_ignore_ascii_case("GET") && effective_resp.status != 0 {
            Arc::make_mut(&mut self.fetch_cache)
                .insert_prefetched(meta.url.clone(), effective_resp);
        }
        let Some(frame_id) = frame_id_opt else {
            return Vec::new();
        };
        let (initial_done, top_site, origin) = {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return Vec::new();
            };
            let was_pending = frame.pending_fetch_urls.remove(&(
                meta.method,
                meta.url,
                meta.body_hash,
                meta.credentials,
            ));
            let done = was_pending && frame.pending_fetch_urls.is_empty();
            (
                done,
                super::frame_state::schemeful_site(&frame.url),
                normalized_origin(&frame.url),
            )
        };
        if initial_done {
            if meta.request_id.is_some() {
                return self.settle_initial_fetch_turn(frame_id, &top_site, &origin);
            }
            if let Some(frame) = self.frames.get_mut(&frame_id)
                && let Some(html) = frame.initial_html.take()
            {
                let local_storage = self
                    .local_storage_by_origin
                    .entry((top_site, origin))
                    .or_default();
                let before_local_storage = local_storage.clone();
                replay_document_scripts(frame, &html, &self.fetch_cache, local_storage);
                return diff_local_storage(&before_local_storage, local_storage);
            }
        }
        Vec::new()
    }

    fn settle_initial_fetch_turn(
        &mut self,
        frame_id: u64,
        top_site: &str,
        origin: &str,
    ) -> Vec<(String, Option<String>)> {
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.initial_html = None;
        }
        let ls_key = (top_site.to_owned(), origin.to_owned());
        let before_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        if let Ok(axp_browser_ipc::RendererToHost::TickFrameResult {
            pending_subresources,
            navigate_url,
            navigate_replace,
            ..
        }) = self.tick_frame_with_raf(frame_id, 0, false)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            frame.pending_tick_subresources.extend(pending_subresources);
            if let Some(url) = navigate_url {
                frame.pending_navigation = Some((url, navigate_replace));
            }
        }
        let after_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }

    fn ingest_image_subresource(&mut self, completed: &CompletedSubresource) {
        let key = super::bench_subresources::subresource_url_header(&completed.headers)
            .unwrap_or_else(|| format!("stream:{}", completed.stream_id));
        let decoded_ok = (200..300).contains(&completed.status)
            && self
                .image_cache
                .insert_or_decode(key, &completed.body)
                .is_ok();
        let ev = if decoded_ok { "load" } else { "error" };
        let limits = self.active_js_limits();
        if let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id)
            && let Some(raw_url) =
                super::bench_subresources::subresource_url_header(&completed.headers)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            if decoded_ok {
                frame.layout_dirty = true;
            } else {
                let ls_key = (
                    super::frame_state::schemeful_site(&frame.url),
                    normalized_origin(&frame.url),
                );
                let origin = ls_key.1.clone();
                let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
                super::bench_subresources_dynamic::dispatch_dynamic_image_event_on_frame(
                    frame,
                    &raw_url,
                    ev,
                    limits,
                    &self.fetch_cache,
                    local_storage,
                    &origin,
                    &mut self.pending_fetch_meta,
                );
            }
            super::bench_subresources_dynamic::dispatch_dynamic_image_event_on_agents(
                frame,
                &raw_url,
                ev,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
    }

    fn ingest_stylesheet_subresource(&mut self, completed: &CompletedSubresource) {
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return;
        };
        let url_opt = super::bench_subresources::subresource_url_header(&completed.headers);
        let limits = self.active_js_limits();
        if !(200..300).contains(&completed.status) {
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "error", limits);
            }
            return;
        }
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "error", limits);
            }
            return;
        };
        let css = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        if !css.trim().is_empty() {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return;
            };
            let stylesheet_base_url = url_opt
                .as_deref()
                .map(|raw_url| resolve_url_against_base(&frame.url, raw_url))
                .unwrap_or_else(|| frame.url.clone());
            let wrapped_css = url_opt.as_deref().and_then(|raw_url| {
                wrap_stylesheet_media_query(&frame.dom, &frame.url, raw_url, css)
            });
            let effective_css = wrapped_css.as_deref().unwrap_or(css);
            append_external_stylesheet(&mut frame.dom, effective_css);
            super::subresource_ingest_helpers::register_font_faces_from_css(
                frame,
                effective_css,
                &stylesheet_base_url,
            );
            frame.styles_dirty = true;
            frame.layout_dirty = true;
            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
            frame.cursor = frame.cursor.saturating_add(1);
        }
        if let Some(ref raw_url) = url_opt {
            self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "load", limits);
        }
        let _ = self.refresh_frame_layout_with_resources(frame_id);
    }

    fn dispatch_dynamic_stylesheet_event(
        &mut self,
        frame_id: u64,
        raw_url: &str,
        event_type: &str,
        limits: crate::js::JsLimits,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let origin = ls_key.1.clone();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        super::bench_subresources_dynamic::dispatch_dynamic_stylesheet_event_on_frame(
            frame,
            raw_url,
            event_type,
            limits,
            &self.fetch_cache,
            local_storage,
            &origin,
            &mut self.pending_fetch_meta,
        );
    }

    fn ingest_font_subresource(&mut self, completed: &CompletedSubresource) {
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return;
        };
        let Some(url_opt) = super::bench_subresources::subresource_url_header(&completed.headers)
        else {
            return;
        };
        let mut needs_refresh = false;
        {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return;
            };
            let resolved = resolve_url_against_base(&frame.url, &url_opt);
            let base_url = frame.url.clone();
            let match_fn = |candidate: &str| {
                candidate == url_opt || resolve_url_against_base(&base_url, candidate) == resolved
            };
            if !(200..300).contains(&completed.status) {
                let _ = frame.font_faces.mark_error_by_url(match_fn);
                return;
            }
            match crate::font_decode::decode_web_font(&completed.body) {
                Ok(sfnt) => {
                    let updated = frame.font_faces.mark_loaded_by_url(match_fn, &sfnt);
                    if updated > 0 {
                        frame.styles_dirty = true;
                        frame.layout_dirty = true;
                        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
                        frame.cursor = frame.cursor.saturating_add(1);
                        needs_refresh = true;
                    }
                }
                Err(_) => {
                    let _ = frame.font_faces.mark_error_by_url(match_fn);
                }
            }
        }
        if needs_refresh {
            let _ = self.refresh_frame_layout_with_resources(frame_id);
        }
    }

    fn ingest_failed_script_subresource(
        &mut self,
        frame_id: u64,
        url_opt: Option<&str>,
        limits: crate::js::JsLimits,
        max_hints: usize,
    ) -> Vec<(String, Option<String>)> {
        let mut is_tracked = false;
        if let Some(raw_url) = url_opt {
            let mut failed_resolved = None;
            if let Some(frame) = self.frames.get_mut(&frame_id) {
                let resolved = resolve_url_against_base(&frame.url, raw_url);
                is_tracked = is_tracked_script_url(frame, raw_url)
                    || frame.pending_script_urls.contains(&resolved);
                frame.pending_script_urls.remove(&resolved);
                frame.pending_script_urls.remove(raw_url);
                frame.failed_script_urls.insert(resolved.clone());
                frame.failed_script_urls.insert(raw_url.to_owned());
                let _ = mark_iframe_script_completed(frame, &resolved, raw_url, "", max_hints);
                let _ = super::bench_subresources_dynamic::ingest_agent_script_subresource(
                    frame,
                    raw_url,
                    "error",
                    None,
                    limits,
                    &self.fetch_cache,
                    &mut self.local_storage_by_origin,
                    &mut self.pending_fetch_meta,
                );
                failed_resolved = Some(resolved);
            }
            if let Some(resolved) = failed_resolved {
                let err_msg =
                    format!("TypeError: Failed to fetch dynamically imported module: {resolved}");
                self.finish_module_load_on_frame(
                    frame_id,
                    &resolved,
                    Err(err_msg),
                    None,
                    limits,
                    max_hints,
                );
            }
            self.dispatch_dynamic_script_event(frame_id, raw_url, "error", limits);
        }
        if !is_tracked {
            return Vec::new();
        }
        let mut writes = self.try_finalize_pending_scripts(frame_id);
        writes.extend(self.try_finalize_pending_iframes(frame_id));
        writes
    }

    fn is_script_blocked_for_frame(
        &self,
        frame_id: u64,
        url_opt: Option<&str>,
        headers: &[(String, String)],
        source: &str,
    ) -> Option<bool> {
        let frame = self.frames.get(&frame_id)?;
        let is_module = match url_opt {
            Some(raw_url) => {
                let resolved = resolve_url_against_base(&frame.url, raw_url);
                super::frame_state::is_module_script_url(&frame.dom, &frame.url, raw_url)
                    || super::frame_state::is_module_script_url(&frame.dom, &frame.url, &resolved)
                    || frame.module_script_urls.contains(&resolved)
                    || (frame.pending_script_urls.contains(&resolved)
                        && !is_tracked_script_url(frame, raw_url))
            }
            None => false,
        };
        Some(should_block_script_response(
            &frame.url, url_opt, headers, source, is_module,
        ))
    }

    fn ingest_script_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let url_opt = super::bench_subresources::subresource_url_header(&completed.headers);
        if !(200..300).contains(&completed.status) {
            return self.ingest_failed_script_subresource(
                frame_id,
                url_opt.as_deref(),
                limits,
                max_hints,
            );
        }
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let source = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let Some(blocked) = self.is_script_blocked_for_frame(
            frame_id,
            url_opt.as_deref(),
            &completed.headers,
            source,
        ) else {
            return Vec::new();
        };
        if blocked {
            return self.ingest_failed_script_subresource(
                frame_id,
                url_opt.as_deref(),
                limits,
                max_hints,
            );
        }
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let allow_origin = completed.headers.iter().find_map(|(name, value)| {
            name.eq_ignore_ascii_case("access-control-allow-origin")
                .then(|| value.trim().to_owned())
        });
        let (is_dom_module_script, is_module_url, is_tracked) = match url_opt.as_deref() {
            Some(raw_url) => register_ingested_script_source(
                frame,
                raw_url,
                source,
                allow_origin.clone(),
                max_hints,
            ),
            None => (false, false, false),
        };
        if let Some(ref raw_url) = url_opt {
            let resolved = resolve_url_against_base(&frame.url, raw_url);
            let shared_src = frame
                .module_sources
                .get(&resolved)
                .map(|m| Arc::clone(&m.source))
                .unwrap_or_else(|| Arc::from(source));
            self.finish_module_load_on_frame(
                frame_id,
                &resolved,
                Ok(shared_src),
                allow_origin.clone(),
                limits,
                max_hints,
            );
        }
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if is_tracked || (is_module_url && !is_dom_module_script) {
            let mut writes = self.try_finalize_pending_scripts(frame_id);
            writes.extend(self.try_finalize_pending_iframes(frame_id));
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_script_event(frame_id, raw_url, "load", limits);
            }
            return writes;
        }
        if let Some(ref raw_url) = url_opt
            && super::bench_subresources_dynamic::ingest_agent_script_subresource(
                frame,
                raw_url,
                "load",
                Some(source),
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            )
        {
            return Vec::new();
        }
        self.execute_ingested_script(
            frame_id,
            url_opt.as_deref(),
            source,
            is_dom_module_script,
            limits,
        )
    }

    fn execute_ingested_script(
        &mut self,
        frame_id: u64,
        url_opt: Option<&str>,
        source: &str,
        is_dom_module_script: bool,
        limits: crate::js::JsLimits,
    ) -> Vec<(String, Option<String>)> {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let (already_executed, current_script) = url_opt.map_or((false, None), |raw_url| {
            mark_script_slots_executed(frame, raw_url)
        });
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let before_local_storage = local_storage.clone();
        if !already_executed && !source.trim().is_empty() {
            let res = if is_dom_module_script {
                super::iframe_ingest::eval_dynamic_module_script(
                    frame,
                    url_opt,
                    source,
                    limits,
                    &self.fetch_cache,
                    local_storage,
                )
            } else {
                apply_script_to_frame_with_current(
                    frame,
                    source,
                    current_script,
                    limits,
                    &self.fetch_cache,
                    local_storage,
                )
                .map(|_| ())
            };
            if let Err(err) = res {
                frame.last_script_error = Some(err.to_string());
            }
        }
        if let Some(raw_url) = url_opt {
            self.dispatch_dynamic_script_event(frame_id, raw_url, "load", limits);
        }
        let Some(frame) = self.frames.get(&frame_id) else {
            return Vec::new();
        };
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        diff_local_storage(&before_local_storage, local_storage)
    }

    fn finish_module_load_on_frame(
        &mut self,
        frame_id: u64,
        resolved_url: &str,
        result: Result<Arc<str>, String>,
        allow_origin: Option<String>,
        limits: crate::js::JsLimits,
        max_hints: usize,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        if frame.js_actor.is_none() {
            return;
        }
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let url = frame.url.clone();
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let turn_state = super::bench_subresources::take_turn_state(frame, local_storage);
        let Some(actor) = frame.js_actor.as_mut() else {
            return;
        };
        let (returned, outcome, err) = actor.finish_module_load(
            turn_state,
            resolved_url.to_owned(),
            result,
            allow_origin,
            limits,
            Some(url),
            Arc::clone(&self.fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        );
        super::bench_subresources::restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        super::frame_state::apply_turn_side_effects(frame, &outcome);
        super::bench_subresources::record_turn_subresource_hints(frame, &outcome, max_hints);
    }

    fn dispatch_dynamic_script_event(
        &mut self,
        frame_id: u64,
        raw_url: &str,
        event_type: &str,
        limits: crate::js::JsLimits,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let origin = ls_key.1.clone();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        super::bench_subresources_dynamic::dispatch_dynamic_script_event_on_frame(
            frame,
            raw_url,
            event_type,
            limits,
            &self.fetch_cache,
            local_storage,
            &origin,
            &mut self.pending_fetch_meta,
        );
    }
}

pub(super) use super::subresource_ingest_helpers::resolve_url_against_base;
pub(super) use crate::js::http_cache::strip_url_fragment;

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireSubresourceKind};

    use crate::engine::CoreRenderer;
    use crate::subresource::CompletedSubresource;

    fn make_completed(
        stream_id: u64,
        frame_id: u64,
        kind: &str,
        url: &str,
        content_type: &str,
        body: &str,
    ) -> CompletedSubresource {
        CompletedSubresource {
            stream_id,
            status: 200,
            headers: vec![
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("x-axp-kind".to_owned(), kind.to_owned()),
                ("x-axp-url".to_owned(), url.to_owned()),
                ("content-type".to_owned(), content_type.to_owned()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn static_iframe_fetches_child_html_and_relative_script_and_fires_onload() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="status">init</div>
            <iframe id="sub" src="/sub/child.html"></iframe>
            <script>
              window.onChildReady = function(msg) {
                var el = document.getElementById("sub").contentDocument.getElementById("child-out");
                document.getElementById("status").textContent = msg + ":" + el.textContent;
              };
              window.loaded = false;
              document.getElementById("sub").onload = function() {
                window.loaded = true;
                var cur = document.getElementById("status").textContent;
                document.getElementById("status").textContent = cur + ":loaded";
              };
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="child-out">before</div>
            <script src="child.js"></script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let tick = renderer.tick_frame(frame_id, 0).expect("tick after html");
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
                    && h.raw_url == "http://127.0.0.1:8080/sub/child.js"
            }),
            "expected resolved child script URL, got {pending:?}"
        );

        let child_js = r#"
            document.getElementById("child-out").textContent = "after";
            window.parent.onChildReady("ok");
        "#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/sub/child.js",
            "application/javascript",
            child_js,
        ));

        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("ok:after:loaded"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn dynamic_iframe_discovers_document_and_ticks_child_raf() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="container"></div>
            <div id="status">waiting</div>
            <script>
              window.onChildTick = function(val) {
                document.getElementById("status").textContent = "raf:" + val;
              };
              var f = document.createElement("iframe");
              f.id = "dyn";
              f.src = "/sub/child.html";
              document.getElementById("container").appendChild(f);
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="c">0</div>
            <script>
              requestAnimationFrame(function() {
                document.getElementById("c").textContent = "1";
                window.parent.onChildTick(document.getElementById("c").textContent);
              });
            </script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let _ = renderer.tick_frame(frame_id, 16).expect("tick child raf");
        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("raf:1"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn importmap_inline_module_discovers_mapped_and_transitive_deps_and_executes() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script type="importmap">
            {
                "imports": {
                    "pkg": "/libs/pkg/index.js",
                    "pkg/": "/libs/pkg/"
                }
            }
            </script>
        </head><body>
            <div id="out">pending</div>
            <script type="module">
                import { x } from 'pkg';
                import { y } from 'pkg/sub/a.js';
                document.getElementById('out').textContent = x + ':' + y;
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/app/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open importmap page");
        let (frame_id, subresources) = match nav {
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
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/index.js"
            }),
            "expected mapped 'pkg' script hint, got {subresources:?}"
        );
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/a.js"
            }),
            "expected mapped 'pkg/sub/a.js' script hint, got {subresources:?}"
        );
        assert_eq!(renderer.last_script_error(frame_id), None);

        // Ingest pkg/index.js (leaf module).
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/index.js",
            "application/javascript",
            "export const x = 'hello';",
        ));

        // Ingest pkg/sub/a.js which transitively imports ./b.js.
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/a.js",
            "application/javascript",
            "import { b } from './b.js'; export const y = 'a-' + b;",
        ));

        let RendererToHost::TickFrameResult {
            pending_subresources: pending,
            ..
        } = renderer
            .tick_frame(frame_id, 0)
            .expect("tick for transitive")
        else {
            panic!("expected TickFrameResult");
        };
        assert!(pending.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/b.js"
        }));
        let _ = renderer.ingest_completed_subresource(make_completed(
            3,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/b.js",
            "application/javascript",
            "export const b = 'world';",
        ));
        assert_eq!(renderer.last_script_error(frame_id), None);
        let q = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("hello:a-world"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    fn push_doc_subresource(
        renderer: &mut CoreRenderer,
        stream_id: u64,
        frame_id: u64,
        url: &str,
        html: &str,
        seed_json: Option<String>,
    ) -> RendererToHost {
        let mut headers = vec![
            ("x-axp-kind".to_owned(), "document".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            ("x-axp-url".to_owned(), url.to_owned()),
            ("content-type".to_owned(), "text/html".to_owned()),
        ];
        if let Some(seed) = seed_json {
            headers.push(("x-axp-child-storage".to_owned(), seed));
        }
        let _ = renderer.handle_command_sync(axp_browser_ipc::HostToRenderer::SubresourceHeaders {
            stream_id,
            status: 200,
            headers,
            total_len: Some(html.len() as u64),
        });
        renderer.handle_subresource_chunk(stream_id, 0, html.as_bytes().to_vec(), true)
    }

    #[test]
    fn cross_origin_iframe_local_storage_is_double_keyed_and_emits_child_writes() {
        let mut renderer = CoreRenderer::new();
        let top_html = r#"<!doctype html><html><body>
            <iframe src="https://child.example/frame.html"></iframe>
        </body></html>"#;
        let child_write_html = r#"<!doctype html><html><body>
            <script>localStorage.setItem('cid', 'from-a');</script>
        </body></html>"#;
        let child_read_html = r#"<!doctype html><html><body>
            <script>
                parent.postMessage(String(localStorage.getItem('cid')), '*');
            </script>
        </body></html>"#;
        let top_b_html = r#"<!doctype html><html><body>
            <div id="msg">none</div>
            <script>
                window.addEventListener('message', function(e) {
                    document.getElementById('msg').textContent = String(e.data);
                });
            </script>
            <iframe src="https://child.example/frame.html"></iframe>
        </body></html>"#;

        let RendererToHost::Navigated { frame_id: f_a, .. } = renderer
            .open_url(1, "https://top-a.example/", Some(top_html), Vec::new())
            .expect("open top-a")
        else {
            panic!("expected Navigated");
        };
        let ack_a = push_doc_subresource(
            &mut renderer,
            1,
            f_a,
            "https://child.example/frame.html",
            child_write_html,
            None,
        );
        match ack_a {
            RendererToHost::SubresourceAck {
                child_storage_writes,
                ..
            } => assert_eq!(
                child_storage_writes,
                vec![(
                    "https://child.example".to_owned(),
                    "cid".to_owned(),
                    Some("from-a".to_owned())
                )]
            ),
            other => panic!("expected SubresourceAck, got {other:?}"),
        }

        let RendererToHost::Navigated { frame_id: f_b, .. } = renderer
            .open_url(2, "https://top-b.example/", Some(top_b_html), Vec::new())
            .expect("open top-b")
        else {
            panic!("expected Navigated");
        };
        let _ = push_doc_subresource(
            &mut renderer,
            2,
            f_b,
            "https://child.example/frame.html",
            child_read_html,
            None,
        );
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(f_b, "#msg")
            .expect("query #msg")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("null"));

        let RendererToHost::Navigated { frame_id: f_b2, .. } = renderer
            .open_url(3, "https://top-b.example/", Some(top_b_html), Vec::new())
            .expect("open top-b reload")
        else {
            panic!("expected Navigated");
        };
        let seed_json =
            serde_json::to_string(&vec![("cid", "seeded-from-disk")]).expect("serialize seed");
        let _ = push_doc_subresource(
            &mut renderer,
            3,
            f_b2,
            "https://child.example/frame.html",
            child_read_html,
            Some(seed_json),
        );
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(f_b2, "#msg")
            .expect("query #msg reloaded")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("seeded-from-disk"));
    }

    #[test]
    fn cross_origin_module_loads_with_acao_header() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">init</div>
<script type="module" src="https://cdn.example.test/app.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let completed = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://cdn.example.test/app.js".to_owned(),
                ),
                ("access-control-allow-origin".to_owned(), "*".to_owned()),
            ],
            body: br#"document.getElementById('out').textContent = 'cors-ok';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(completed);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("cors-ok"));
    }

    #[test]
    fn modulepreload_static_import_waits_for_preloaded_chunk() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<link rel="modulepreload" href="/chunks/dep.js">
<script type="module" src="/app.js"></script>
</head><body><div id="out">pending</div></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // Entry module arrives BEFORE preloaded chunk.
        let app_js = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/app.js".to_owned(),
                ),
            ],
            body: br#"import { val } from "./chunks/dep.js"; document.getElementById('out').textContent = val;"#
                .to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(app_js);
        // Must still be waiting for dep.js — not executed with "module not found".
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/chunks/dep.js"),
            "static import must remain in pending_script_urls until preloaded chunk arrives"
        );
        let dep_js = CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/dep.js".to_owned(),
                ),
            ],
            body: br#"export const val = 'loaded-dep';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(dep_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("loaded-dep"));
    }

    #[test]
    fn document_current_script_src_during_external_classic_script() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/runtime.js?v=1"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let runtime_js = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/runtime.js?v=1".to_owned(),
                ),
            ],
            body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(runtime_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("/chunks/runtime.js?v=1"));
    }

    #[test]
    fn document_current_script_src_during_untracked_async_script() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/async.js" async></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let async_js = CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/async.js".to_owned(),
                ),
            ],
            body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(async_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("/chunks/async.js"));
    }

    #[test]
    fn document_scrolling_element_matches_document_element() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out">none</div><script>
            const ok = document.scrollingElement === document.documentElement;
            const st = document.scrollingElement.scrollTop;
            document.getElementById('out').textContent = ok + ':' + (typeof st);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("true:number"));
    }

    #[test]
    fn document_type_constructor_prototype_exists() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out">none</div><script>
            document.getElementById('out').textContent =
                (typeof DocumentType) + ':' + (DocumentType.prototype instanceof Node);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("function:true"));
    }

    #[test]
    fn document_write_external_script_runs_before_following_script() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="https://cdn.missing.test/lib.js"></script>
<script>window.LIB || document.write('<script src="/local/lib.js"><\/script>');</script>
<script src="/app.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // Simulate missing CDN script (HTTP -1 / 0).
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 0,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://cdn.missing.test/lib.js".to_owned(),
                ),
            ],
            body: Vec::new(),
        });
        // app.js arrives; inline fallback runs document.write and pauses before app.js!
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/app.js".to_owned(),
                ),
            ],
            body: br#"document.getElementById('out').textContent = window.LIB || 'missing';"#
                .to_vec(),
        });
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/local/lib.js"),
            "document.write fallback script must be queued before following scripts run"
        );
        // Now the local fallback arrives and runs before app.js.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/local/lib.js".to_owned(),
                ),
            ],
            body: br#"window.LIB = 'fallback-ok';"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("fallback-ok"));
    }

    #[test]
    fn dynamic_create_element_script_executes_once_and_does_not_pause() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>
window.COUNT = 0;
var s = document.createElement('script');
s.src = '/dyn.js';
document.body.appendChild(s);
</script>
<script src="/after.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // /after.js arrives and runs without waiting for /dyn.js.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/after.js".to_owned(),
                ),
            ],
            body: br#"window.AFTER_RAN = true; document.getElementById('out').textContent = 'after:' + window.COUNT;"#.to_vec(),
        });
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/dyn.js"),
            "createElement('script') must not pause parser-inserted scripts"
        );
        // /dyn.js arrives and executes exactly once.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/dyn.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
        });
        // Redelivering the same script URL must not execute the same <script> element again.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/dyn.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("count:1"));
    }

    #[test]
    fn document_write_external_script_executes_once() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>window.COUNT = 0; document.write('<script src="/written.js"><\/script>');</script>
<script src="/tail.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/tail.js".to_owned(),
                ),
            ],
            body: br#"document.getElementById('out').textContent = 'count:' + window.COUNT;"#
                .to_vec(),
        });
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/written.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1;"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("count:1"));
    }

    #[test]
    fn print_media_stylesheet_does_not_hide_screen_content() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" media="print" href="/print.css">
</head><body>
<div id="sidebar" class="extra-services">Access Paper PDF</div>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/print.css".to_owned(),
                ),
            ],
            body: br#".extra-services { display: none; }"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "body")
            .expect("query body")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert!(
            text.as_deref().unwrap_or("").contains("Access Paper PDF"),
            "print-only stylesheet must not hide screen text, got: {text:?}"
        );
    }

    #[test]
    fn stylesheet_link_dispatches_load_and_error_events() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <link id="ok-css" rel="stylesheet" href="/a.css">
            <link id="bad-css" rel="stylesheet" href="/missing.css">
        </head><body><div id="out"></div><script>
            var log = [];
            document.getElementById("ok-css").addEventListener("load", function() {
                log.push("load:/a.css");
                document.getElementById("out").textContent = log.join("|");
            });
            document.getElementById("bad-css").addEventListener("error", function() {
                log.push("error:/missing.css");
                document.getElementById("out").textContent = log.join("|");
            });
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/a.css".to_owned(),
                ),
            ],
            body: br#"body { color: black; }"#.to_vec(),
        });
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 404,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/missing.css".to_owned(),
                ),
            ],
            body: Vec::new(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("load:/a.css|error:/missing.css"));
    }

    #[test]
    fn window_origin_link_rel_and_dynamic_stylesheet_hint_and_load() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head></head><body><div id="out"></div><script>
            var originOk = (globalThis.origin === window.origin) && (window.origin === location.origin) && (window.origin === "https://www.typescriptlang.org");
            var link = document.createElement("link");
            link.rel = "stylesheet";
            link.href = "/dyn.css";
            var relOk = link.rel === "stylesheet" && link.getAttribute("rel") === "stylesheet";
            link.addEventListener("load", function() {
                document.getElementById("out").textContent = originOk + "|" + relOk + "|loaded";
            });
            document.head.appendChild(link);
            document.getElementById("out").textContent = originOk + "|" + relOk + "|pending";
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://www.typescriptlang.org/play",
                Some(html),
                Vec::new(),
            )
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = renderer.tick_frame(frame_id, 50).expect("tick frame")
        else {
            panic!("expected TickFrameResult");
        };
        assert!(
            pending_subresources.iter().any(|h| {
                h.kind == axp_browser_ipc::WireSubresourceKind::Stylesheet
                    && h.raw_url == "https://www.typescriptlang.org/dyn.css"
            }),
            "expected dynamic stylesheet hint, got: {pending_subresources:?}"
        );
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://www.typescriptlang.org/dyn.css".to_owned(),
                ),
            ],
            body: br#"body { color: green; }"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("true|true|loaded"));
    }

    #[test]
    fn stylesheet_load_event_and_query_selector_text_see_waiting_stylesheet() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <link id="s" rel="stylesheet" href="https://example.test/late.css">
        </head><body>
            <div id="box">visible</div>
            <div id="hidden">secret</div>
            <div id="out">pending</div>
            <script>
              document.getElementById("s").addEventListener("load", function() {
                var box = document.getElementById("box");
                var cs = getComputedStyle(box);
                var rect = box.getBoundingClientRect();
                document.getElementById("out").textContent = [
                  cs.color,
                  cs.width,
                  Math.round(rect.width),
                  box.offsetWidth
                ].join("|");
              });
            </script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "stylesheet",
            "https://example.test/late.css",
            "text/css",
            "#box { color: rgb(0, 128, 0); width: 240px; } #hidden { display: none; }",
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("rgb(0, 128, 0)|240px|240|240"));
        let RendererToHost::QuerySelectorTextResult {
            found: body_found,
            text: body_text,
        } = renderer
            .query_selector_text(frame_id, "body")
            .expect("query body")
        else {
            panic!("unexpected body query result");
        };
        assert!(body_found);
        let body_text = body_text.unwrap_or_default();
        assert!(
            !body_text.contains("secret"),
            "expected display:none from waiting stylesheet to hide #hidden, got: {body_text:?}"
        );
    }

    #[test]
    fn cross_origin_json_script_blocked_by_orb_fires_error_without_syntax_error() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="out">pending</div>
            <script id="orb-target" src="https://api.other.test/data.json"></script>
            <script>
              document.getElementById("orb-target").addEventListener("error", function() {
                document.getElementById("out").textContent = "blocked-error";
              });
              document.getElementById("orb-target").addEventListener("load", function() {
                document.getElementById("out").textContent = "unexpected-load";
              });
            </script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://api.other.test/data.json",
            "application/json; charset=utf-8",
            r#"{"key": "value"}"#,
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("blocked-error"));
        assert!(
            renderer
                .last_script_error(frame_id)
                .is_none_or(|e| !e.contains("SyntaxError")),
            "ORB-blocked JSON script must not raise SyntaxError, got: {:?}",
            renderer.last_script_error(frame_id)
        );
    }

    #[test]
    fn same_origin_and_js_mime_scripts_execute_normally() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="out">init</div>
            <script src="https://app.example.test/same.js"></script>
            <script src="https://cdn.other.test/cross.js"></script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://app.example.test/same.js",
            "application/json",
            r#"document.getElementById("out").textContent = "same";"#,
        ));
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "https://cdn.other.test/cross.js",
            "text/javascript; charset=utf-8",
            r#"document.getElementById("out").textContent += "|cross";"#,
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("same|cross"));
    }

    #[test]
    fn stylesheet_and_font_ingestion_preserves_intrinsic_image_and_font_layout() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" href="/site.css">
</head><body style="margin:0;padding:0;font-family:'WideFace', sans-serif;font-size:16px;">
<img id="hero" src="/hero.png">
<p id="label">Measurement sample</p>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };

        let mut png_bytes = Vec::new();
        image::DynamicImage::new_rgba8(120, 48)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode 120x48 png");
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "image".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("content-type".to_owned(), "image/png".to_owned()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/hero.png".to_owned(),
                ),
            ],
            body: png_bytes,
        });

        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/site.css".to_owned(),
                ),
            ],
            body: br#"@font-face { font-family: 'WideFace'; src: url('/wide.ttf'); font-weight: 400; } p { margin: 0; }"#
                .to_vec(),
        });

        let wide_font_bytes =
            crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 700, false).to_vec();
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "font".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/wide.ttf".to_owned(),
                ),
            ],
            body: wide_font_bytes,
        });

        let _ = renderer
            .capture(frame_id, 400, 300)
            .expect("capture after stylesheet and font ingestion");
        let dom = renderer.dom(frame_id).expect("dom");
        let layout = renderer.layout(frame_id).expect("layout");
        let img_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("hero"))
            .expect("hero img")
            .slot_index;
        let bounds = layout.bounds(img_slot).expect("hero bounds");
        assert_eq!(
            (bounds[2], bounds[3]),
            (120.0, 48.0),
            "intrinsic <img> dimensions must survive stylesheet and font ingestion"
        );
    }
}
