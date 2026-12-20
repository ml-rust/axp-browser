//! Bounded `boa_engine` script execution entrypoints over [`SlabDom`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::{Context, Source};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
pub use crate::js::backend::{JsFetchResponse, JsLimits, JsRunOutcome, StoragePair};
use crate::js::backend::{WatchdogTimer, configure_context_limits};
use crate::js::dom_bridge::{
    DomBridgeState, FetchCacheKey, dispatch_lifecycle_event, install_dom_globals,
};
use crate::js::modules::{
    ImportMapModuleLoader, ModuleFetchResponse, ModuleFetcher, ScriptItem,
    evaluate_module_source_with_loader,
};
use crate::js::observer::drain_mutation_observers;
use crate::js::web_apis::{dispatch_document_load_event, drain_timers};
use crate::js::web_std::{drain_animation_frames, drain_microtasks};

const MAX_TRAVERSAL_NODES: usize = 65_536;

/// Execute all inline JavaScript `<script>` elements in document order against `dom`.
///
/// Skips external `<script src="...">` elements and non-JavaScript `type` attributes
/// such as `application/json`.
pub fn execute_document_scripts(
    dom: &mut SlabDom,
    limits: JsLimits,
) -> Result<JsRunOutcome, CoreEngineError> {
    let (outcome, err) = execute_document_scripts_with_partial(dom, None, None, limits, None, None);
    match err {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// Execute all inline JavaScript `<script>` elements and external `<script type="module" src>`
/// elements in document order against `dom`, using `fetcher` for external ES module sources.
pub fn execute_document_scripts_with_modules(
    dom: &mut SlabDom,
    base_url: Option<&str>,
    limits: JsLimits,
    fetcher: Rc<dyn ModuleFetcher>,
) -> Result<JsRunOutcome, CoreEngineError> {
    let items = collect_script_items(dom);
    if items.is_empty() {
        return Ok(JsRunOutcome::default());
    }
    let (outcome, err) = run_script_items_with_partial(
        dom,
        &items,
        (base_url, true, None),
        limits,
        None,
        None,
        None,
        Some(fetcher),
    );
    match err {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// Execute inline document scripts and return both any partial outcome and an optional error.
pub(crate) fn execute_document_scripts_with_partial(
    dom: &mut SlabDom,
    base_url: Option<&str>,
    fetch_cache: Option<&HashMap<FetchCacheKey, JsFetchResponse>>,
    limits: JsLimits,
    max_timer_delay_ms: Option<u64>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    execute_document_scripts_with_modules_partial(
        dom,
        base_url,
        fetch_cache,
        None,
        limits,
        max_timer_delay_ms,
        storage,
    )
}

/// Execute inline and external-module document scripts with optional pre-fetched module sources.
pub(crate) fn execute_document_scripts_with_modules_partial(
    dom: &mut SlabDom,
    base_url: Option<&str>,
    fetch_cache: Option<&HashMap<FetchCacheKey, JsFetchResponse>>,
    module_sources: Option<&HashMap<String, ModuleFetchResponse>>,
    limits: JsLimits,
    max_timer_delay_ms: Option<u64>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let items = collect_script_items(dom);
    if items.is_empty() {
        return (JsRunOutcome::default(), None);
    }
    run_script_items_with_partial(
        dom,
        &items,
        (base_url, true, max_timer_delay_ms),
        limits,
        fetch_cache,
        storage,
        module_sources,
        None,
    )
}

/// Evaluate a single JavaScript snippet with a pre-fetched response cache for `fetch(...)`.
#[cfg(test)]
pub(crate) fn eval_script_on_dom_with_fetch(
    dom: &mut SlabDom,
    source: &str,
    base_url: Option<&str>,
    limits: JsLimits,
    fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let item = ScriptItem::Classic(source.to_owned());
    run_script_items_with_partial(
        dom,
        &[item],
        (base_url, false, None),
        limits,
        Some(fetch_cache),
        storage,
        None,
        None,
    )
}

/// Drain pending JS promise jobs and `queueMicrotask` callbacks in bounded rounds.
pub(crate) fn drain_all_microtasks_watched(
    _state: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    for _ in 0..8 {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        context
            .run_jobs()
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_microtasks(context, watchdog)?;
    }
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    context
        .run_jobs()
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    Ok(())
}

fn build_module_context(
    base_url: Option<&str>,
    module_sources: Option<&HashMap<String, ModuleFetchResponse>>,
    fetcher: Option<Rc<dyn ModuleFetcher>>,
) -> Result<(Context, Rc<ImportMapModuleLoader>), CoreEngineError> {
    let mut loader = ImportMapModuleLoader::new(base_url.map(str::to_owned));
    if let Some(sources) = module_sources {
        for (url, resp) in sources {
            loader.register_source_with_cors(
                url.clone(),
                resp.source.clone(),
                resp.allow_origin.clone(),
            );
        }
    }
    if let Some(f) = fetcher {
        loader.set_fetcher(f);
    }
    let loader = Rc::new(loader);
    let context = Context::builder()
        .module_loader(Rc::clone(&loader))
        .build()
        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
    Ok((context, loader))
}

pub(crate) fn execute_script_items(
    items: &[ScriptItem],
    loader: &Rc<ImportMapModuleLoader>,
    base_url: Option<&str>,
    shared: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    watchdog: &WatchdogTimer,
    scripts_executed: &mut usize,
) -> Result<(), CoreEngineError> {
    for item in items {
        if let ScriptItem::ImportMap(source) = item {
            let import_map = loader.import_map();
            let mut map = import_map
                .try_borrow_mut()
                .map_err(|_| CoreEngineError::Script("import map re-entrancy error".to_owned()))?;
            map.merge_json(source)?;
        }
    }
    for item in items {
        watchdog.check()?;
        match item {
            ScriptItem::ImportMap(_) => {}
            ScriptItem::Classic(source) => {
                context
                    .eval(Source::from_bytes(source.as_str()))
                    .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
                *scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, context, Some(watchdog))?;
            }
            ScriptItem::Module(source) => {
                evaluate_module_source_with_loader(
                    source,
                    base_url,
                    Some(loader),
                    shared,
                    context,
                    Some(watchdog),
                )?;
                *scripts_executed = scripts_executed.saturating_add(1);
            }
            ScriptItem::ExternalModule {
                src,
                crossorigin: _,
            } => {
                let resolved = loader.resolve_specifier(src, base_url)?;
                let source = loader.fetch_module_source(&resolved)?;
                evaluate_module_source_with_loader(
                    &source,
                    Some(resolved.as_str()),
                    Some(loader),
                    shared,
                    context,
                    Some(watchdog),
                )?;
                *scripts_executed = scripts_executed.saturating_add(1);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_script_items_with_partial(
    dom: &mut SlabDom,
    scripts: &[ScriptItem],
    (base_url, dispatch_dom_content_loaded, max_timer_delay_ms): (Option<&str>, bool, Option<u64>),
    limits: JsLimits,
    fetch_cache: Option<&HashMap<FetchCacheKey, JsFetchResponse>>,
    mut storage: Option<StoragePair<'_>>,
    module_sources: Option<&HashMap<String, ModuleFetchResponse>>,
    fetcher: Option<Rc<dyn ModuleFetcher>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let watchdog = WatchdogTimer::new(limits);
    if let Err(err) = watchdog.check() {
        return (JsRunOutcome::default(), Some(err));
    }
    let owned_dom = std::mem::take(dom);
    let owned_cache = fetch_cache.cloned().unwrap_or_default();
    let (owned_local, owned_session) = match storage.as_mut() {
        Some((local, session)) => (std::mem::take(*local), std::mem::take(*session)),
        None => (HashMap::new(), HashMap::new()),
    };
    let shared = Rc::new(RefCell::new(DomBridgeState::new(
        owned_dom,
        limits,
        base_url.map(str::to_owned),
        owned_cache,
        owned_local,
        owned_session,
    )));
    let (mut context, loader) = match build_module_context(base_url, module_sources, fetcher) {
        Ok(pair) => pair,
        Err(err) => {
            if let Ok(mut guard) = shared.try_borrow_mut() {
                *dom = std::mem::take(&mut guard.dom);
            }
            return (JsRunOutcome::default(), Some(err));
        }
    };
    configure_context_limits(&mut context, limits);

    let mut scripts_executed = 0usize;
    let eval_res = install_dom_globals(&mut context, Rc::clone(&shared))
        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
        .and_then(|()| {
            execute_script_items(
                scripts,
                &loader,
                base_url,
                &shared,
                &mut context,
                &watchdog,
                &mut scripts_executed,
            )?;
            if dispatch_dom_content_loaded {
                watchdog.check()?;
                dispatch_lifecycle_event(&mut context, "DOMContentLoaded")
                    .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
                drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
                watchdog.check()?;
                dispatch_document_load_event(&mut context)
                    .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
                drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
            }
            watchdog.check()?;
            drain_mutation_observers(&mut context, Some(&watchdog))?;
            drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
            watchdog.check()?;
            drain_animation_frames(&mut context, Some(&watchdog))?;
            drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
            watchdog.check()?;
            drain_timers(&mut context, max_timer_delay_ms, Some(&watchdog))?;
            drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
            watchdog.check()?;
            drain_mutation_observers(&mut context, Some(&watchdog))?;
            drain_all_microtasks_watched(&shared, &mut context, Some(&watchdog))?;
            Ok(())
        });

    let canvas_frames = crate::js::web_std::snapshot_canvas_frames(&mut context);

    // Drop the context before extracting the DOM so no Rc clones remain in host data.
    drop(context);

    extract_script_outcome(
        dom,
        storage,
        &shared,
        scripts_executed,
        eval_res,
        &watchdog,
        canvas_frames,
    )
}

fn extract_script_outcome(
    dom: &mut SlabDom,
    storage: Option<StoragePair<'_>>,
    shared: &Rc<RefCell<DomBridgeState>>,
    scripts_executed: usize,
    eval_res: Result<(), CoreEngineError>,
    watchdog: &WatchdogTimer,
    canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    match shared.try_borrow_mut() {
        Ok(mut guard) => {
            *dom = std::mem::take(&mut guard.dom);
            if let Some((local, session)) = storage {
                *local = std::mem::take(&mut guard.local_storage);
                *session = std::mem::take(&mut guard.session_storage);
            }
            let outcome = JsRunOutcome {
                scripts_executed,
                dom_mutated: guard.dom_mutated,
                console_logs: std::mem::take(&mut guard.console_logs),
                scroll_to: guard.scroll_to,
                last_url: guard.last_url.take(),
                history_entries: std::mem::take(&mut guard.history_entries),
                submitted_forms: std::mem::take(&mut guard.submitted_forms),
                pending_fetches: std::mem::take(&mut guard.pending_fetches),
                default_prevented: false,
                canvas_frames,
            };
            let err = eval_res.err().or_else(|| watchdog.check().err());
            (outcome, err)
        }
        Err(_) => (
            JsRunOutcome {
                scripts_executed,
                ..JsRunOutcome::default()
            },
            Some(CoreEngineError::Script(
                "DOM bridge remained borrowed after script context dropped".to_owned(),
            )),
        ),
    }
}

pub(crate) fn collect_script_items(dom: &SlabDom) -> Vec<ScriptItem> {
    let mut scripts = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_TRAVERSAL_NODES {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            let raw_type = slot.attr("type");
            if let Some(src) = slot.attr("src") {
                if raw_type.is_some_and(|t| t.trim().eq_ignore_ascii_case("module"))
                    && !src.trim().is_empty()
                {
                    scripts.push(ScriptItem::ExternalModule {
                        src: src.trim().to_owned(),
                        crossorigin: slot.attr("crossorigin").map(str::to_owned),
                    });
                }
            } else if let Some(kind) = classify_script_type(raw_type) {
                let text = dom.text_content(idx);
                if !text.trim().is_empty() {
                    scripts.push(match kind {
                        InlineScriptKind::Classic => ScriptItem::Classic(text),
                        InlineScriptKind::Module => ScriptItem::Module(text),
                        InlineScriptKind::ImportMap => ScriptItem::ImportMap(text),
                    });
                }
            }
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    scripts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineScriptKind {
    Classic,
    Module,
    ImportMap,
}

fn classify_script_type(raw_type: Option<&str>) -> Option<InlineScriptKind> {
    const CLASSIC_TYPES: &[&str] = &[
        "",
        "text/javascript",
        "application/javascript",
        "text/ecmascript",
        "application/ecmascript",
    ];
    let Some(trimmed) = raw_type.map(str::trim) else {
        return Some(InlineScriptKind::Classic);
    };
    if trimmed.eq_ignore_ascii_case("importmap") {
        return Some(InlineScriptKind::ImportMap);
    }
    if trimmed.eq_ignore_ascii_case("module") {
        return Some(InlineScriptKind::Module);
    }
    if CLASSIC_TYPES
        .iter()
        .any(|k| trimmed.eq_ignore_ascii_case(k))
    {
        return Some(InlineScriptKind::Classic);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::js::dom_bridge::JsPendingFetch;
    use axp_browser_ipc::WireCredentialsMode;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn dom_content_loaded_dispatches_to_document_and_window_listeners() {
        let html = r#"<!doctype html><html><body>
            <div id="log">init</div>
            <script>
                document.addEventListener("DOMContentLoaded", function(e) {
                    var el = document.getElementById("log");
                    el.textContent = e.type + ":doc";
                });
                window.addEventListener("DOMContentLoaded", function(e) {
                    var el = document.getElementById("log");
                    el.textContent = el.textContent + "+" + e.type + ":win";
                });
            </script>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let outcome = execute_document_scripts(&mut dom, JsLimits::default())
            .expect("execute document scripts");
        assert!(outcome.dom_mutated);
        assert_eq!(
            text_by_id(&dom, "log"),
            "DOMContentLoaded:doc+DOMContentLoaded:win"
        );
    }

    #[test]
    fn fetch_data_url_json_and_base64_resolve_and_mutate_dom() {
        let html = r#"<!doctype html><html><body>
            <div id="json-out">pending</div>
            <div id="b64-out">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('data:application/json,{"greeting":"hello"}')
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById("json-out").textContent = d.greeting;
                });
            fetch('data:text/plain;base64,V29ybGQ=')
                .then(function(r) { return r.text(); })
                .then(function(t) {
                    document.getElementById("b64-out").textContent = t;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.dom_mutated);
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "json-out"), "hello");
        assert_eq!(text_by_id(&dom, "b64-out"), "World");
    }

    #[test]
    fn fetch_uncached_url_records_pending_fetch_and_rejects() {
        let html = r#"<!doctype html><html><body><div id="err">none</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/missing').catch(function(e) {
                document.getElementById("err").textContent = e.message;
            });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/page"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/missing".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
            }]
        );
        assert_eq!(text_by_id(&dom, "err"), "fetch target not prefetched");
    }

    #[test]
    fn fetch_uncached_post_records_method_headers_and_body() {
        let html = r#"<!doctype html><html><body><div id="err">none</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/items', {
                method: 'post',
                headers: { 'Content-Type': 'application/json', 'X-Token': 'abc' },
                body: '{"name":"widget"}'
            }).catch(function(e) {
                document.getElementById("err").textContent = e.message;
            });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/app"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/items".to_owned(),
                method: "POST".to_owned(),
                headers: vec![
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                    ("X-Token".to_owned(), "abc".to_owned()),
                ],
                body: Some(br#"{"name":"widget"}"#.to_vec()),
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
            }]
        );
        assert_eq!(text_by_id(&dom, "err"), "fetch target not prefetched");
    }

    #[test]
    fn fetch_init_parses_method_headers_body_and_rejects_forbidden_methods() {
        let html = r#"<!doctype html><html><body>
            <div id="post-out">pending</div>
            <div id="head-out">pending</div>
            <div id="bad-method">pending</div>
            <div id="control-method">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        let submit_response = JsFetchResponse {
            status: 201,
            url: "https://example.test/api/submit".to_owned(),
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body_bytes: br#"{"saved":true}"#.to_vec(),
            timed_out: false,
        };
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/submit".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(br#"{"name":"test"}"#),
                "same-origin".to_owned(),
            ),
            submit_response.clone(),
        );
        cache.insert(
            (
                "HEAD".to_owned(),
                "https://example.test/api/submit".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            submit_response,
        );
        let script = r#"
            fetch('/api/submit', {
                method: 'post',
                headers: { 'Content-Type': 'application/json', 'X-Custom': '1' },
                body: JSON.stringify({ name: 'test' })
            })
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById('post-out').textContent = String(d.saved);
                });

            fetch('/api/submit', {
                method: 'head',
                headers: [['Accept', 'application/json']]
            })
                .then(function(r) { return r.text(); })
                .then(function(t) {
                    document.getElementById('head-out').textContent = 'len:' + t.length;
                });

            fetch('/api/submit', { method: 'BOGUS' })
                .catch(function(e) {
                    document.getElementById('bad-method').textContent = e.name;
                });

            fetch('/api/submit', { method: 'TRACE' })
                .catch(function(e) {
                    document.getElementById('control-method').textContent = e.name;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.dom_mutated);
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "post-out"), "true");
        assert_eq!(text_by_id(&dom, "head-out"), "len:0");
        assert_eq!(text_by_id(&dom, "bad-method"), "TypeError");
        assert_eq!(text_by_id(&dom, "control-method"), "TypeError");
    }

    #[test]
    fn fetch_cache_separates_same_url_get_and_post_and_settles_status_zero() {
        let html = r#"<!doctype html><html><body>
            <div id="get-out">pending</div>
            <div id="post-out">pending</div>
            <div id="net-err">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/item".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/item".to_owned(),
                headers: Vec::new(),
                body_bytes: b"from-get".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/item".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"x"),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 201,
                url: "https://example.test/api/item".to_owned(),
                headers: Vec::new(),
                body_bytes: b"from-post".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/down".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/api/down".to_owned(),
                headers: Vec::new(),
                body_bytes: Vec::new(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/item')
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('get-out').textContent = t; });
            fetch('/api/item', { method: 'POST', body: 'x' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('post-out').textContent = t; });
            fetch('/api/down')
                .catch(function(e) {
                    document.getElementById('net-err').textContent = e.name + ':' + e.message;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "get-out"), "from-get");
        assert_eq!(text_by_id(&dom, "post-out"), "from-post");
        assert_eq!(text_by_id(&dom, "net-err"), "TypeError:fetch network error");
    }

    #[test]
    fn pending_fetches_deduplicate_by_url_method_and_body() {
        let html = r#"<!doctype html><html><body></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            fetch('/api/items', { method: 'POST', body: '{"a":1}' }).catch(function() {});
            fetch('/api/items', { method: 'POST', body: '{"a":1}' }).catch(function() {});
            fetch('/api/items', { method: 'POST', body: '{"a":2}' }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(outcome.pending_fetches.len(), 2);
        assert_eq!(
            outcome.pending_fetches[0].body,
            Some(br#"{"a":1}"#.to_vec())
        );
        assert_eq!(
            outcome.pending_fetches[1].body,
            Some(br#"{"a":2}"#.to_vec())
        );
    }

    #[test]
    fn fetch_aborted_signal_rejects_with_abort_error_without_pending_fetch() {
        let html = r#"<!doctype html><html><body><div id="out">pending</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var ctrl = new AbortController();
            ctrl.abort();
            fetch('/api/never', { method: 'POST', body: 'hi', signal: ctrl.signal })
                .then(function() {
                    document.getElementById('out').textContent = 'unexpected-ok';
                })
                .catch(function(e) {
                    document.getElementById('out').textContent = e.name;
                });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "out"), "AbortError");
    }

    #[test]
    fn fetch_cache_separates_post_bodies_without_collision() {
        let html = r#"<!doctype html><html><body>
            <div id="a">pending</div>
            <div id="b">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"alpha"),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/echo".to_owned(),
                headers: Vec::new(),
                body_bytes: b"echo:alpha".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"beta"),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/echo".to_owned(),
                headers: Vec::new(),
                body_bytes: b"echo:beta".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/echo', { method: 'POST', body: 'alpha' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('a').textContent = t; });
            fetch('/api/echo', { method: 'POST', body: 'beta' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('b').textContent = t; });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert!(outcome.pending_fetches.is_empty());
        assert_eq!(text_by_id(&dom, "a"), "echo:alpha");
        assert_eq!(text_by_id(&dom, "b"), "echo:beta");
    }

    #[test]
    fn fetch_non_empty_post_does_not_hit_empty_body_cache_entry() {
        let html = r#"<!doctype html><html><body><div id="out">pending</div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/submit".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/submit".to_owned(),
                headers: Vec::new(),
                body_bytes: b"empty-body-response".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/submit', { method: 'POST', body: 'non-empty' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('out').textContent = t; })
                .catch(function(e) { document.getElementById('out').textContent = 'miss:' + e.message; });
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "out"), "miss:fetch target not prefetched");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/submit".to_owned(),
                method: "POST".to_owned(),
                headers: Vec::new(),
                body: Some(b"non-empty".to_vec()),
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
            }]
        );
    }

    #[test]
    fn dom_exception_constructor_abort_error_and_quota_exceeded_error() {
        let html = r#"<!doctype html><html><body>
            <div id="ctor">pending</div>
            <div id="abort">pending</div>
            <div id="quota">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var ex = new DOMException('bad state', 'InvalidStateError');
            var def = new DOMException();
            document.getElementById('ctor').textContent =
                String(ex instanceof DOMException) + ':' +
                String(ex instanceof Error) + ':' +
                ex.name + ':' + ex.message + ':' +
                def.name + ':' + def.message;

            var ctrl = new AbortController();
            ctrl.abort();
            fetch('/api/aborted', { signal: ctrl.signal }).catch(function(e) {
                document.getElementById('abort').textContent =
                    String(e instanceof DOMException) + ':' + e.name;
            });

            try {
                for (var i = 0; i < 260; i++) {
                    localStorage.setItem('k' + i, 'v');
                }
            } catch (e) {
                document.getElementById('quota').textContent =
                    String(e instanceof DOMException) + ':' + e.name;
            }
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/app"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "ctor"),
            "true:true:InvalidStateError:bad state:Error:"
        );
        assert_eq!(text_by_id(&dom, "abort"), "true:AbortError");
        assert_eq!(text_by_id(&dom, "quota"), "true:QuotaExceededError");
    }

    #[test]
    fn local_storage_dispatches_storage_events_on_window() {
        let html = r#"<!doctype html><html><body><div id="log"></div></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var events = [];
            window.addEventListener('storage', function(e) {
                events.push([e.type, String(e.key), String(e.oldValue), String(e.newValue), e.url].join('|'));
            });
            localStorage.setItem('theme', 'dark');
            localStorage.setItem('theme', 'dark');
            localStorage.setItem('theme', 'light');
            localStorage.removeItem('missing');
            localStorage.removeItem('theme');
            localStorage.clear();
            localStorage.setItem('a', '1');
            localStorage.clear();
            document.getElementById('log').textContent = events.join('\n');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/settings"),
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "log"),
            [
                "storage|theme|null|dark|https://example.test/settings",
                "storage|theme|dark|light|https://example.test/settings",
                "storage|theme|light|null|https://example.test/settings",
                "storage|a|null|1|https://example.test/settings",
                "storage|null|null|null|https://example.test/settings",
            ]
            .join("\n")
        );
    }

    #[test]
    fn xml_http_request_get_post_and_data_url() {
        let html = r#"<!doctype html><html><body>
            <div id="get">pending</div>
            <div id="post">pending</div>
            <div id="data">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/info".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/info".to_owned(),
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body_bytes: br#"{"ok":true}"#.to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "POST".to_owned(),
                "https://example.test/api/echo".to_owned(),
                axp_browser_ipc::fnv1a_64_hex(b"hello"),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 201,
                url: "https://example.test/api/echo".to_owned(),
                headers: vec![("X-Reply".to_owned(), "yes".to_owned())],
                body_bytes: b"echo:hello".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            var states = [];
            var x1 = new XMLHttpRequest();
            states.push(x1.readyState);
            x1.onreadystatechange = function() { states.push(x1.readyState); };
            x1.onload = function() {
                document.getElementById('get').textContent =
                    String(x1 instanceof XMLHttpRequest) + ':' +
                    states.join(',') + ':' +
                    x1.status + ':' +
                    x1.getResponseHeader('content-type') + ':' +
                    x1.responseText;
            };
            x1.open('GET', '/api/info', true);
            x1.send();

            var x2 = new XMLHttpRequest();
            x2.open('post', '/api/echo');
            x2.setRequestHeader('X-Custom', '1');
            x2.onload = function() {
                document.getElementById('post').textContent =
                    x2.status + ':' + x2.getResponseHeader('x-reply') + ':' + x2.responseText;
            };
            x2.send('hello');

            var x3 = new XMLHttpRequest();
            x3.open('GET', 'data:text/plain;base64,SGk=');
            x3.onload = function() {
                document.getElementById('data').textContent = x3.status + ':' + x3.responseText;
            };
            x3.send();
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "get"),
            r#"true:0,1,2,3,4:200:application/json:{"ok":true}"#
        );
        assert_eq!(text_by_id(&dom, "post"), "201:yes:echo:hello");
        assert_eq!(text_by_id(&dom, "data"), "200:Hi");
    }

    #[test]
    fn xml_http_request_error_and_uncached_paths() {
        let html = r#"<!doctype html><html><body>
            <div id="err0">pending</div>
            <div id="miss">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/down".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/api/down".to_owned(),
                headers: Vec::new(),
                body_bytes: Vec::new(),
                timed_out: false,
            },
        );
        let script = r#"
            var x4 = new XMLHttpRequest();
            x4.open('GET', '/api/down');
            x4.onerror = function() {
                document.getElementById('err0').textContent = 'err:' + x4.readyState + ':' + x4.status;
            };
            x4.send();

            var x5 = new XMLHttpRequest();
            x5.open('POST', '/api/uncached');
            x5.setRequestHeader('X-Test', 'ok');
            x5.onerror = function() {
                document.getElementById('miss').textContent = 'miss:' + x5.readyState + ':' + x5.status;
            };
            x5.send('payload');
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "err0"), "err:4:0");
        assert_eq!(text_by_id(&dom, "miss"), "miss:4:0");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/uncached".to_owned(),
                method: "POST".to_owned(),
                headers: vec![("X-Test".to_owned(), "ok".to_owned())],
                body: Some(b"payload".to_vec()),
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
            }]
        );
    }

    #[test]
    fn fetch_array_buffer_preserves_non_utf8_bytes_and_credentials_include() {
        let html = r#"<!doctype html><html><body>
            <div id="bin">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let raw = vec![0xFFu8, 0x00, 0xFE, 0x01];
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/raw".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/raw".to_owned(),
                headers: vec![(
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                )],
                body_bytes: raw,
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/raw')
                .then(function(r) { return r.arrayBuffer(); })
                .then(function(buf) {
                    var bytes = new Uint8Array(buf);
                    document.getElementById('bin').textContent =
                        String(buf instanceof ArrayBuffer) + ':' +
                        Array.from(bytes).join(',');
                });
            fetch('/api/auth', { credentials: 'include' }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "bin"), "true:255,0,254,1");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/auth".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::Include,
                timeout_ms: None,
            }]
        );
    }

    #[test]
    fn single_buffer_body_bytes_and_body_text_lossy_decoding() {
        let resp = JsFetchResponse {
            status: 200,
            url: "https://example.test/bin".to_owned(),
            headers: Vec::new(),
            body_bytes: vec![b'A', 0xFF, b'B'],
            timed_out: false,
        };
        assert_eq!(resp.body_bytes, vec![b'A', 0xFF, b'B']);
        assert_eq!(resp.body_text().as_ref(), "A\u{FFFD}B");
    }

    #[test]
    fn fetch_credentials_omit_vs_include_separate_cache_and_pending() {
        let html = r#"<!doctype html><html><body>
            <div id="omit">pending</div>
            <div id="inc">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/me".to_owned(),
                String::new(),
                "omit".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/me".to_owned(),
                headers: Vec::new(),
                body_bytes: b"anon".to_vec(),
                timed_out: false,
            },
        );
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/me".to_owned(),
                String::new(),
                "include".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/me".to_owned(),
                headers: Vec::new(),
                body_bytes: b"authed".to_vec(),
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/me', { credentials: 'omit' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('omit').textContent = t; });
            fetch('/api/me', { credentials: 'include' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('inc').textContent = t; });
            fetch('/api/uncached', { credentials: 'omit' }).catch(function() {});
            fetch('/api/uncached', { credentials: 'include' }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "omit"), "anon");
        assert_eq!(text_by_id(&dom, "inc"), "authed");
        assert_eq!(outcome.pending_fetches.len(), 2);
        assert_eq!(
            outcome.pending_fetches[0].credentials,
            WireCredentialsMode::Omit
        );
        assert_eq!(
            outcome.pending_fetches[1].credentials,
            WireCredentialsMode::Include
        );
    }

    #[test]
    fn abort_signal_timeout_forwards_timeout_ms_and_rejects_with_timeout_error() {
        let html = r#"<!doctype html><html><body>
            <div id="sig">pending</div>
            <div id="err">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/slow".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 0,
                url: "https://example.test/api/slow".to_owned(),
                headers: Vec::new(),
                body_bytes: Vec::new(),
                timed_out: true,
            },
        );
        let script = r#"
            var s1 = AbortSignal.timeout(40);
            var sMax = AbortSignal.timeout(999999);
            var sMin = AbortSignal.timeout(0);
            document.getElementById('sig').textContent =
                String(s1.aborted) + ':' + s1.__axp_timeout_ms + ':' +
                sMax.__axp_timeout_ms + ':' + sMin.__axp_timeout_ms;
            fetch('/api/slow', { signal: AbortSignal.timeout(40) })
                .catch(function(e) {
                    document.getElementById('err').textContent =
                        String(e instanceof DOMException) + ':' + e.name;
                });
            fetch('/api/pending-slow', { signal: AbortSignal.timeout(40) }).catch(function() {});
        "#;
        let (outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "sig"), "false:40:30000:1");
        assert_eq!(text_by_id(&dom, "err"), "true:TimeoutError");
        assert_eq!(
            outcome.pending_fetches,
            vec![JsPendingFetch {
                url: "https://example.test/api/pending-slow".to_owned(),
                method: "GET".to_owned(),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: Some(40),
            }]
        );
    }

    #[test]
    fn response_body_used_bytes_and_clone_semantics() {
        let html = r#"<!doctype html><html><body>
            <div id="bytes">pending</div>
            <div id="used">pending</div>
            <div id="cloned">pending</div>
            <div id="clone-err">pending</div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let mut cache = HashMap::new();
        cache.insert(
            (
                "GET".to_owned(),
                "https://example.test/api/payload".to_owned(),
                String::new(),
                "same-origin".to_owned(),
            ),
            JsFetchResponse {
                status: 200,
                url: "https://example.test/api/payload".to_owned(),
                headers: vec![("x-tag".to_owned(), "v1".to_owned())],
                body_bytes: vec![0xDE, 0xAD, 0xBE, 0xEF],
                timed_out: false,
            },
        );
        let script = r#"
            fetch('/api/payload').then(function(r) {
                var before = r.bodyUsed;
                var copy = r.clone();
                var copyBefore = copy.bodyUsed;
                r.bytes().then(function(u8) {
                    var after = r.bodyUsed;
                    document.getElementById('bytes').textContent =
                        String(u8 instanceof Uint8Array) + ':' + Array.from(u8).join(',');
                    r.text().catch(function(e) {
                        document.getElementById('used').textContent =
                            String(before) + ':' + String(after) + ':' + e.name + ':' + e.message;
                    });
                    try {
                        r.clone();
                        document.getElementById('clone-err').textContent = 'no-throw';
                    } catch (e) {
                        document.getElementById('clone-err').textContent = e.name;
                    }
                });
                copy.bytes().then(function(u8) {
                    document.getElementById('cloned').textContent =
                        String(copyBefore) + ':' + String(copy.bodyUsed) + ':' +
                        copy.headers.get('x-tag') + ':' + Array.from(u8).join(',');
                });
            });
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected script error: {err:?}");
        assert_eq!(text_by_id(&dom, "bytes"), "true:222,173,190,239");
        assert_eq!(
            text_by_id(&dom, "used"),
            "false:true:TypeError:body stream already read"
        );
        assert_eq!(text_by_id(&dom, "cloned"), "false:true:v1:222,173,190,239");
        assert_eq!(text_by_id(&dom, "clone-err"), "TypeError");
    }
}
