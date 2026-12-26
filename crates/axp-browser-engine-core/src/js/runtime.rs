//! Bounded `ecmar` script execution entrypoints over [`SlabDom`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{Realm, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
pub use crate::js::backend::{JsLimits, JsRunOutcome, StoragePair};
use crate::js::backend::{WatchdogTimer, configure_realm_limits};
use crate::js::data_url::decode_data_url_script;
use crate::js::dom_bridge::{
    DomBridgeState, FetchCacheMap, dispatch_lifecycle_event, install_dom_globals,
};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::modules::{
    ImportMapModuleLoader, ModuleFetchResponse, ModuleFetcher, ScriptItem,
    evaluate_module_source_with_loader,
};
use crate::js::observer::drain_mutation_observers;
use crate::js::web_apis::{dispatch_document_load_event, drain_timers, has_body_onload_attr};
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
    if items.is_empty() && !has_body_onload_attr(dom) {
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
    fetch_cache: Option<&FetchCacheMap>,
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
    fetch_cache: Option<&FetchCacheMap>,
    module_sources: Option<&HashMap<String, ModuleFetchResponse>>,
    limits: JsLimits,
    max_timer_delay_ms: Option<u64>,
    storage: Option<StoragePair<'_>>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let items = collect_script_items(dom);
    if items.is_empty() && !has_body_onload_attr(dom) {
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
    fetch_cache: &FetchCacheMap,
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
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    for _ in 0..8 {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        vm.drain_microtasks()
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_microtasks(vm, watchdog)?;
    }
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    vm.drain_microtasks()
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    crate::js::iframe_lifecycle::drain_unhandled_rejections(vm, None);
    Ok(())
}

fn build_module_realm(
    base_url: Option<&str>,
    limits: JsLimits,
    module_sources: Option<&HashMap<String, ModuleFetchResponse>>,
    fetcher: Option<Rc<dyn ModuleFetcher>>,
) -> Result<(Realm, Rc<ImportMapModuleLoader>), CoreEngineError> {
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
    let mut realm = Realm::with_config(make_vm_config(limits))
        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
    if !limits.allow_jit {
        realm.set_jit_enabled(false);
    }
    realm.set_module_loader(Some(Box::new((*loader).clone())));
    Ok((realm, loader))
}

pub(crate) fn execute_script_items(
    items: &[ScriptItem],
    loader: &Rc<ImportMapModuleLoader>,
    base_url: Option<&str>,
    shared: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    watchdog: &WatchdogTimer,
    scripts_executed: &mut usize,
) -> Result<(), CoreEngineError> {
    for item in items {
        if let ScriptItem::ImportMap(source) = item {
            let import_map = loader.import_map();
            let mut map = import_map
                .try_borrow_mut()
                .map_err(|_| CoreEngineError::Script("import map re-entrancy error".to_owned()))?;
            map.merge_json_with_base(source, base_url)?;
        }
    }
    for item in items {
        watchdog.check()?;
        match item {
            ScriptItem::ImportMap(_) => {}
            ScriptItem::Classic(source) => {
                let prev_script = shared.try_borrow_mut().ok().and_then(|mut guard| {
                    let prev = guard.current_script;
                    let found = guard.dom.iter_slots().find_map(|slot| {
                        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
                            || slot.attr("src").is_some()
                        {
                            return None;
                        }
                        let ty = slot.attr("type").map(str::trim).unwrap_or("");
                        if ty.eq_ignore_ascii_case("module") || ty.eq_ignore_ascii_case("importmap")
                        {
                            return None;
                        }
                        (guard.dom.text_content(slot.slot_index) == *source).then_some((
                            None,
                            slot.slot_index,
                            slot.generation,
                        ))
                    });
                    guard.current_script = found;
                    prev
                });
                let eval_res = vm
                    .eval_source(source.strip_prefix('\u{FEFF}').unwrap_or(source))
                    .map_err(|js_err| CoreEngineError::Script(js_err.to_string()));
                if let Ok(mut guard) = shared.try_borrow_mut() {
                    guard.current_script = prev_script;
                }
                eval_res?;
                *scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, vm, Some(watchdog))?;
            }
            ScriptItem::Module(source) => {
                evaluate_module_source_with_loader(
                    source,
                    base_url,
                    Some(loader),
                    shared,
                    vm,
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
                    vm,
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
    fetch_cache: Option<&FetchCacheMap>,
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
    let (mut realm, loader) = match build_module_realm(base_url, limits, module_sources, fetcher) {
        Ok(pair) => pair,
        Err(err) => {
            if let Ok(mut guard) = shared.try_borrow_mut() {
                *dom = std::mem::take(&mut guard.dom);
            }
            return (JsRunOutcome::default(), Some(err));
        }
    };
    configure_realm_limits(realm.vm_mut(), limits);

    let mut scripts_executed = 0usize;
    let eval_res = install_dom_globals(realm.vm_mut(), Rc::clone(&shared))
        .map(|_| ())
        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
        .and_then(|()| {
            crate::js::stop_timer::with_turn_stop(realm.vm_mut(), limits, |vm| {
                execute_script_items(
                    scripts,
                    &loader,
                    base_url,
                    &shared,
                    vm,
                    &watchdog,
                    &mut scripts_executed,
                )?;
                if dispatch_dom_content_loaded {
                    watchdog.check()?;
                    dispatch_lifecycle_event(vm, "DOMContentLoaded")
                        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
                    drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                    watchdog.check()?;
                    dispatch_document_load_event(vm)
                        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
                    drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                }
                watchdog.check()?;
                drain_mutation_observers(vm, Some(&watchdog))?;
                drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                watchdog.check()?;
                drain_animation_frames(vm, Some(&watchdog))?;
                drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                watchdog.check()?;
                drain_timers(vm, max_timer_delay_ms, Some(&watchdog))?;
                drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                watchdog.check()?;
                drain_mutation_observers(vm, Some(&watchdog))?;
                drain_all_microtasks_watched(&shared, vm, Some(&watchdog))?;
                Ok(())
            })
        });

    let canvas_frames = crate::js::web_std::snapshot_canvas_frames(realm.vm_mut());
    let dialogs = crate::js::focus_forms::drain_vm_dialogs(realm.vm_mut());
    let pending_navigation = crate::js::location::take_pending_navigation(realm.vm_mut());
    let missing_module_urls = loader.take_missing_module_urls();

    // Drop the realm before extracting the DOM so no Rc clones remain in host state.
    drop(realm);

    extract_script_outcome(
        dom,
        storage,
        &shared,
        scripts_executed,
        eval_res,
        &watchdog,
        canvas_frames,
        dialogs,
        pending_navigation,
        missing_module_urls,
    )
}

#[allow(clippy::too_many_arguments)]
fn extract_script_outcome(
    dom: &mut SlabDom,
    storage: Option<StoragePair<'_>>,
    shared: &Rc<RefCell<DomBridgeState>>,
    scripts_executed: usize,
    eval_res: Result<(), CoreEngineError>,
    watchdog: &WatchdogTimer,
    canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    dialogs: Vec<axp_browser_ipc::WireDialogEvent>,
    pending_navigation: Option<(String, bool)>,
    missing_module_urls: Vec<String>,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let (pending_navigation_url, pending_navigation_replace) = match pending_navigation {
        Some((url, replace)) => (Some(url), replace),
        None => (None, false),
    };
    match shared.try_borrow_mut() {
        Ok(mut guard) => {
            *dom = std::mem::take(&mut guard.dom);
            if let Some((local, session)) = storage {
                let (l, s) = guard.sync_top_storage_out();
                *local = l;
                *session = s;
            }
            let outcome = JsRunOutcome {
                scripts_executed,
                dom_mutated: guard.dom_mutated,
                console_logs: std::mem::take(&mut guard.console_logs),
                console_errors: std::mem::take(&mut guard.console_errors),
                unhandled_rejections: std::mem::take(&mut guard.unhandled_rejections),
                scroll_to: guard.scroll_to,
                last_url: guard.last_url.take(),
                pending_navigation_url,
                pending_navigation_replace,
                history_entries: std::mem::take(&mut guard.history_entries),
                submitted_forms: std::mem::take(&mut guard.submitted_forms),
                pending_fetches: std::mem::take(&mut guard.pending_fetches),
                settled_fetch_ids: std::mem::take(&mut guard.settled_fetch_ids),
                cancelled_fetch_ids: std::mem::take(&mut guard.cancelled_fetch_ids),
                missing_module_urls,
                default_prevented: false,
                canvas_frames,
                dialogs,
                cookie_writes: std::mem::take(&mut guard.pending_cookie_writes),
                outbound_agent_messages: std::mem::take(&mut guard.outbound_agent_messages),
                removed_frame_ids: std::mem::take(&mut guard.removed_frame_ids),
                idb_ops: Vec::new(),
                realtime_commands: Vec::new(),
                written_script_slots: std::mem::take(&mut guard.written_script_slots),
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
                "DOM bridge remained borrowed after script realm dropped".to_owned(),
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
                let trimmed = src.trim();
                if trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    if let Some(kind) = classify_script_type(raw_type)
                        && let Some(decoded) = decode_data_url_script(trimmed)
                        && !decoded.trim().is_empty()
                    {
                        scripts.push(match kind {
                            InlineScriptKind::Classic => ScriptItem::Classic(decoded),
                            InlineScriptKind::Module => ScriptItem::Module(decoded),
                            InlineScriptKind::ImportMap => ScriptItem::ImportMap(decoded),
                        });
                    }
                } else if raw_type.is_some_and(|t| t.trim().eq_ignore_ascii_case("module"))
                    && !trimmed.is_empty()
                {
                    scripts.push(ScriptItem::ExternalModule {
                        src: trimmed.to_owned(),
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
