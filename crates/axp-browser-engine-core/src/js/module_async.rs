//! Plan 19 async ES module loading coordinator for `ecmar`.
//!
//! Ready to plug into `ecmar`'s `ModuleLoader::request`, `start_module`, and
//! `finish_module_load` hooks without duplicating module fetch or error routing
//! logic across script types.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Per-frame/per-document key isolating module instances and pending fetches.
///
/// Two frames or documents loading the same URL produce distinct keys so they
/// never share module instances or pending completion state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModuleRequestKey {
    /// Frame identifier owning the module instance.
    pub frame_id: u64,
    /// Optional document identifier inside the frame.
    pub doc_id: Option<u32>,
    /// Fully resolved module URL.
    pub resolved_url: String,
    /// Optional import attribute `type` (for example `"json"`).
    pub import_type: Option<String>,
}

impl ModuleRequestKey {
    /// Create a new per-frame/per-document module request key.
    #[must_use]
    pub fn new(
        frame_id: u64,
        doc_id: Option<u32>,
        resolved_url: impl Into<String>,
        import_type: Option<String>,
    ) -> Self {
        Self {
            frame_id,
            doc_id,
            resolved_url: resolved_url.into(),
            import_type,
        }
    }
}

/// Shared cache of immutable module source text keyed only by `resolved_url`.
///
/// Multiple frames or documents loading the same URL share one `Arc<str>`
/// allocation while still instantiating separate per-key module records.
#[derive(Debug, Clone, Default)]
pub struct SharedModuleSourceCache {
    entries: HashMap<String, Arc<str>>,
}

impl SharedModuleSourceCache {
    /// Create an empty shared source cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up cached source text for `resolved_url`.
    #[must_use]
    pub fn get(&self, resolved_url: &str) -> Option<Arc<str>> {
        self.entries.get(resolved_url).cloned()
    }

    /// Store `source` for `resolved_url` if absent and return the shared `Arc<str>`.
    ///
    /// Returns the existing allocation when `resolved_url` is already cached so
    /// concurrent callers converge on a single `Arc<str>` instance.
    pub fn insert(&mut self, resolved_url: impl Into<String>, source: Arc<str>) -> Arc<str> {
        self.entries
            .entry(resolved_url.into())
            .or_insert(source)
            .clone()
    }

    /// Return the number of distinct cached URLs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the cache holds no module sources.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Caller category for dynamic `import()` expressions.
///
/// All variants route through the same unified request/pending/completion pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DynamicImportCaller {
    /// Dynamic `import()` executed inside an ES module.
    ModuleScript,
    /// Dynamic `import()` executed inside a classic `<script>`.
    ClassicScript,
    /// Dynamic `import()` executed inside a DOM event handler or callback.
    EventHandler,
    /// Dynamic `import()` executed inside a Web Worker.
    Worker,
}

/// Origin of a module load request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModuleRequestOrigin {
    /// Static `<script type="module">` dependency graph request.
    StaticScript,
    /// Dynamic `import()` request from any [`DynamicImportCaller`].
    DynamicImport(DynamicImportCaller),
}

/// Outcome returned when registering a module request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleRequestDisposition {
    /// Caller must dispatch a new network fetch for `key`.
    FetchRequired {
        /// Request key to fetch.
        key: ModuleRequestKey,
        /// Unique waiter identifier assigned to this request.
        waiter_id: u64,
    },
    /// A fetch for `key` is already in flight; caller joined its waiter list.
    Pending {
        /// In-flight request key.
        key: ModuleRequestKey,
        /// Unique waiter identifier assigned to this request.
        waiter_id: u64,
    },
    /// Immutable source text is already cached; no network fetch is required.
    Cached {
        /// Request key for the isolated module instance.
        key: ModuleRequestKey,
        /// Shared source allocation.
        source: Arc<str>,
        /// Unique waiter identifier assigned to this request.
        waiter_id: u64,
    },
}

/// Waiter completion delivered after a fetch finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleLoadCompletion {
    /// Request key whose fetch completed.
    pub key: ModuleRequestKey,
    /// Waiter identifier assigned when the request was registered.
    pub waiter_id: u64,
    /// Origin of the request (static script or dynamic import caller).
    pub origin: ModuleRequestOrigin,
    /// Shared source text on success, or error message on failure.
    pub outcome: Result<Arc<str>, String>,
}

/// HTML `<script type="module">` scheduling category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleScriptKind {
    /// External `<script type="module" src="...">` (deferred by default).
    Deferred,
    /// External `<script type="module" async src="...">`.
    Async,
    /// Inline `<script type="module">...</script>` (deferred in document order).
    Inline,
}

/// Queued HTML module script entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedModuleScript {
    /// Monotonic document-order identifier.
    pub id: u64,
    /// Scheduling kind.
    pub kind: ModuleScriptKind,
    /// Human-readable label or URL for diagnostics.
    pub label: String,
    /// Whether the script's static dependency graph is ready to evaluate.
    pub graph_ready: bool,
    /// Whether the script has been executed.
    pub executed: bool,
}

/// Scheduler enforcing HTML `<script type="module">` execution ordering.
///
/// - Deferred and inline module scripts execute in document order before
///   `DOMContentLoaded`.
/// - Async module scripts execute as soon as their static graph is ready and
///   are never blocked by earlier deferred scripts.
/// - `load` waits for `pending_static_graphs == 0` and never waits for dynamic
///   `import()` requests.
#[derive(Debug, Clone, Default)]
pub struct ModuleScriptQueue {
    next_id: u64,
    scripts: HashMap<u64, QueuedModuleScript>,
    deferred_order: VecDeque<u64>,
    ready_async: VecDeque<u64>,
    pending_static_graphs: usize,
}

impl ModuleScriptQueue {
    /// Create an empty HTML module script queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a module script in document order and return its identifier.
    pub fn enqueue(&mut self, kind: ModuleScriptKind, label: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let entry = QueuedModuleScript {
            id,
            kind,
            label: label.into(),
            graph_ready: false,
            executed: false,
        };
        if matches!(kind, ModuleScriptKind::Deferred | ModuleScriptKind::Inline) {
            self.deferred_order.push_back(id);
        }
        self.scripts.insert(id, entry);
        self.pending_static_graphs = self.pending_static_graphs.saturating_add(1);
        id
    }

    /// Mark the static dependency graph for `script_id` as ready.
    ///
    /// Returns `true` when the script transitioned from waiting to ready.
    pub fn mark_graph_ready(&mut self, script_id: u64) -> bool {
        let Some(entry) = self.scripts.get_mut(&script_id) else {
            return false;
        };
        if entry.graph_ready {
            return false;
        }
        entry.graph_ready = true;
        self.pending_static_graphs = self.pending_static_graphs.saturating_sub(1);
        if entry.kind == ModuleScriptKind::Async {
            self.ready_async.push_back(script_id);
        }
        true
    }

    /// Pop the next module script eligible to execute.
    ///
    /// Ready async module scripts run immediately without waiting for earlier
    /// deferred scripts. Deferred and inline scripts run strictly in document
    /// order.
    pub fn next_ready(&mut self) -> Option<QueuedModuleScript> {
        if let Some(id) = self.ready_async.pop_front() {
            return self.take_executed(id);
        }
        let head_id = *self.deferred_order.front()?;
        let is_ready = self.scripts.get(&head_id).is_some_and(|s| s.graph_ready);
        if !is_ready {
            return None;
        }
        self.deferred_order.pop_front();
        self.take_executed(head_id)
    }

    /// Return the count of static module graphs not yet ready.
    #[must_use]
    pub fn pending_static_graphs(&self) -> usize {
        self.pending_static_graphs
    }

    /// Return `true` when all deferred and inline module scripts have executed.
    #[must_use]
    pub fn can_fire_dom_content_loaded(&self) -> bool {
        self.deferred_order.is_empty()
    }

    /// Return `true` when all static module graphs are ready and executed.
    ///
    /// Dynamic `import()` requests are intentionally excluded from this check.
    #[must_use]
    pub fn can_fire_load(&self) -> bool {
        self.pending_static_graphs == 0 && self.scripts.values().all(|s| s.executed)
    }

    fn take_executed(&mut self, script_id: u64) -> Option<QueuedModuleScript> {
        let entry = self.scripts.get_mut(&script_id)?;
        entry.executed = true;
        Some(entry.clone())
    }
}

/// Destination for module evaluation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleEvalErrorTarget {
    /// Static `<script type="module">` evaluation errors report via `window.onerror`.
    WindowOnError,
    /// Unhandled dynamic `import()` rejections report via `unhandledrejection`.
    UnhandledRejection,
}

/// Routed module evaluation error report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleEvalErrorReport {
    /// Target event handler for the error.
    pub target: ModuleEvalErrorTarget,
    /// Module request key that threw during evaluation.
    pub key: ModuleRequestKey,
    /// Error message string.
    pub message: String,
}

/// Return the error-reporting target for `origin`.
#[must_use]
pub const fn eval_error_target(origin: ModuleRequestOrigin) -> ModuleEvalErrorTarget {
    match origin {
        ModuleRequestOrigin::StaticScript => ModuleEvalErrorTarget::WindowOnError,
        ModuleRequestOrigin::DynamicImport(_) => ModuleEvalErrorTarget::UnhandledRejection,
    }
}

/// Build a routed evaluation error report for `origin`, `key`, and `message`.
#[must_use]
pub fn route_eval_error(
    origin: ModuleRequestOrigin,
    key: ModuleRequestKey,
    message: impl Into<String>,
) -> ModuleEvalErrorReport {
    ModuleEvalErrorReport {
        target: eval_error_target(origin),
        key,
        message: message.into(),
    }
}

#[derive(Debug, Clone)]
struct PendingWaiter {
    waiter_id: u64,
    origin: ModuleRequestOrigin,
}

/// Browser-side Plan 19 async module coordinator.
///
/// Unifies static module script requests and dynamic `import()` callers across
/// per-frame/per-document isolation keys, a shared `Arc<str>` source cache,
/// retry-on-failure semantics, and evaluation error routing.
#[derive(Debug, Clone, Default)]
pub struct AsyncModuleCoordinator {
    next_waiter_id: u64,
    source_cache: SharedModuleSourceCache,
    pending_requests: HashMap<ModuleRequestKey, Vec<PendingWaiter>>,
    script_queue: ModuleScriptQueue,
    eval_errors: Vec<ModuleEvalErrorReport>,
}

impl AsyncModuleCoordinator {
    /// Create a new empty coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Request a dynamic `import()` module from any [`DynamicImportCaller`].
    pub fn request_module(
        &mut self,
        key: ModuleRequestKey,
        caller: DynamicImportCaller,
    ) -> ModuleRequestDisposition {
        self.request_with_origin(key, ModuleRequestOrigin::DynamicImport(caller))
    }

    /// Request a module belonging to a static `<script type="module">` graph.
    pub fn request_static_module(&mut self, key: ModuleRequestKey) -> ModuleRequestDisposition {
        self.request_with_origin(key, ModuleRequestOrigin::StaticScript)
    }

    /// Complete an in-flight fetch for `key` and return all waiter completions once.
    ///
    /// On failure, `key` is removed from `pending_requests` and is never cached
    /// as permanently failed, so a subsequent `import()` queues a fresh fetch.
    pub fn complete_fetch(
        &mut self,
        key: &ModuleRequestKey,
        result: Result<Arc<str>, String>,
    ) -> Vec<ModuleLoadCompletion> {
        let Some(waiters) = self.pending_requests.remove(key) else {
            return Vec::new();
        };
        let outcome = match result {
            Ok(source) => Ok(self.source_cache.insert(key.resolved_url.clone(), source)),
            Err(err) => Err(err),
        };
        waiters
            .into_iter()
            .map(|waiter| ModuleLoadCompletion {
                key: key.clone(),
                waiter_id: waiter.waiter_id,
                origin: waiter.origin,
                outcome: outcome.clone(),
            })
            .collect()
    }

    /// Record and route a module evaluation error.
    pub fn record_eval_error(
        &mut self,
        origin: ModuleRequestOrigin,
        key: ModuleRequestKey,
        message: impl Into<String>,
    ) -> ModuleEvalErrorReport {
        let report = route_eval_error(origin, key, message);
        self.eval_errors.push(report.clone());
        report
    }

    /// Drain recorded evaluation error reports in arrival order.
    pub fn drain_eval_errors(&mut self) -> Vec<ModuleEvalErrorReport> {
        std::mem::take(&mut self.eval_errors)
    }

    /// Access the shared immutable source cache.
    #[must_use]
    pub fn source_cache(&self) -> &SharedModuleSourceCache {
        &self.source_cache
    }

    /// Access the HTML module script queue.
    #[must_use]
    pub fn script_queue(&self) -> &ModuleScriptQueue {
        &self.script_queue
    }

    /// Mutably access the HTML module script queue.
    pub fn script_queue_mut(&mut self) -> &mut ModuleScriptQueue {
        &mut self.script_queue
    }

    /// Return the number of distinct in-flight pending request keys.
    #[must_use]
    pub fn pending_request_count(&self) -> usize {
        self.pending_requests.len()
    }

    /// Return whether `key` currently has an in-flight network request.
    #[must_use]
    pub fn is_pending(&self, key: &ModuleRequestKey) -> bool {
        self.pending_requests.contains_key(key)
    }

    /// Return `true` when `load` may fire (ignores in-flight dynamic imports).
    #[must_use]
    pub fn can_fire_load(&self) -> bool {
        self.script_queue.can_fire_load()
    }

    /// Return the number of in-flight dynamic `import()` waiters.
    #[must_use]
    pub fn pending_dynamic_import_count(&self) -> usize {
        self.pending_requests
            .values()
            .flatten()
            .filter(|w| matches!(w.origin, ModuleRequestOrigin::DynamicImport(_)))
            .count()
    }

    fn request_with_origin(
        &mut self,
        key: ModuleRequestKey,
        origin: ModuleRequestOrigin,
    ) -> ModuleRequestDisposition {
        let waiter_id = self.next_waiter_id;
        self.next_waiter_id = self.next_waiter_id.saturating_add(1);

        if let Some(source) = self.source_cache.get(&key.resolved_url) {
            return ModuleRequestDisposition::Cached {
                key,
                source,
                waiter_id,
            };
        }

        if let Some(waiters) = self.pending_requests.get_mut(&key) {
            waiters.push(PendingWaiter { waiter_id, origin });
            return ModuleRequestDisposition::Pending { key, waiter_id };
        }

        self.pending_requests
            .insert(key.clone(), vec![PendingWaiter { waiter_id, origin }]);
        ModuleRequestDisposition::FetchRequired { key, waiter_id }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(frame_id: u64, doc_id: Option<u32>, url: &str) -> ModuleRequestKey {
        ModuleRequestKey::new(frame_id, doc_id, url, None)
    }

    #[test]
    fn html_module_script_ordering_and_load_excludes_dynamic_imports() {
        let mut coord = AsyncModuleCoordinator::new();
        let deferred_1 = coord
            .script_queue_mut()
            .enqueue(ModuleScriptKind::Deferred, "d1.js");
        let async_1 = coord
            .script_queue_mut()
            .enqueue(ModuleScriptKind::Async, "a1.js");
        let inline_1 = coord
            .script_queue_mut()
            .enqueue(ModuleScriptKind::Inline, "inline-1");
        let deferred_2 = coord
            .script_queue_mut()
            .enqueue(ModuleScriptKind::Deferred, "d2.js");

        assert_eq!(coord.script_queue().pending_static_graphs(), 4);
        assert!(!coord.script_queue().can_fire_dom_content_loaded());
        assert!(!coord.can_fire_load());

        // Async module runs immediately even though deferred_1 is still waiting.
        assert!(coord.script_queue_mut().mark_graph_ready(async_1));
        assert_eq!(
            coord.script_queue_mut().next_ready().map(|s| s.id),
            Some(async_1)
        );

        // Inline and deferred_2 cannot bypass deferred_1.
        assert!(coord.script_queue_mut().mark_graph_ready(inline_1));
        assert!(coord.script_queue_mut().mark_graph_ready(deferred_2));
        assert!(coord.script_queue_mut().next_ready().is_none());

        // Once deferred_1 is ready, document order drains: deferred_1, inline_1, deferred_2.
        assert!(coord.script_queue_mut().mark_graph_ready(deferred_1));
        let mut order = Vec::new();
        while let Some(script) = coord.script_queue_mut().next_ready() {
            order.push(script.id);
        }
        assert_eq!(order, vec![deferred_1, inline_1, deferred_2]);
        assert!(coord.script_queue().can_fire_dom_content_loaded());

        // In-flight dynamic import() MUST NOT block `load`.
        let dyn_key = key(1, Some(1), "https://example.test/lazy.js");
        let disp = coord.request_module(dyn_key.clone(), DynamicImportCaller::ModuleScript);
        assert!(matches!(
            disp,
            ModuleRequestDisposition::FetchRequired { .. }
        ));
        assert_eq!(coord.pending_dynamic_import_count(), 1);
        assert_eq!(coord.script_queue().pending_static_graphs(), 0);
        assert!(coord.can_fire_load());
    }

    #[test]
    fn all_dynamic_import_callers_share_unified_pipeline() {
        let mut coord = AsyncModuleCoordinator::new();
        let url_key = key(7, Some(2), "https://example.test/shared-dyn.js");
        let callers = [
            DynamicImportCaller::ModuleScript,
            DynamicImportCaller::ClassicScript,
            DynamicImportCaller::EventHandler,
            DynamicImportCaller::Worker,
        ];

        for (idx, caller) in callers.iter().copied().enumerate() {
            let disp = coord.request_module(url_key.clone(), caller);
            if idx == 0 {
                assert!(matches!(
                    disp,
                    ModuleRequestDisposition::FetchRequired { .. }
                ));
            } else {
                assert!(matches!(disp, ModuleRequestDisposition::Pending { .. }));
            }
        }

        assert_eq!(coord.pending_request_count(), 1);
        let src: Arc<str> = Arc::from("export const ok = true;");
        let completions = coord.complete_fetch(&url_key, Ok(Arc::clone(&src)));
        assert_eq!(completions.len(), callers.len());
        for (completion, caller) in completions.iter().zip(callers.iter().copied()) {
            assert_eq!(
                completion.origin,
                ModuleRequestOrigin::DynamicImport(caller)
            );
            assert_eq!(completion.outcome, Ok(Arc::clone(&src)));
        }
        assert_eq!(coord.pending_request_count(), 0);
    }

    #[test]
    fn isolates_frames_and_documents_while_sharing_source_arc() {
        let mut coord = AsyncModuleCoordinator::new();
        let url = "https://example.test/lib.js";
        let frame1_doc1 = key(1, Some(1), url);
        let frame2_doc1 = key(2, Some(1), url);
        let frame1_doc2 = key(1, Some(2), url);

        // Separate keys produce separate pending entries.
        assert!(matches!(
            coord.request_module(frame1_doc1.clone(), DynamicImportCaller::ModuleScript),
            ModuleRequestDisposition::FetchRequired { .. }
        ));
        assert!(matches!(
            coord.request_module(frame2_doc1.clone(), DynamicImportCaller::ModuleScript),
            ModuleRequestDisposition::FetchRequired { .. }
        ));
        assert_eq!(coord.pending_request_count(), 2);

        // Completing frame 1 does NOT complete frame 2's pending entry.
        let src1: Arc<str> = Arc::from("export const answer = 42;");
        let c1 = coord.complete_fetch(&frame1_doc1, Ok(Arc::clone(&src1)));
        assert_eq!(c1.len(), 1);
        assert!(coord.is_pending(&frame2_doc1));

        // Completing frame 2 reuses frame 1's Arc<str> allocation.
        let src2: Arc<str> = Arc::from("export const answer = 42;");
        let c2 = coord.complete_fetch(&frame2_doc1, Ok(src2));
        assert_eq!(c2.len(), 1);
        assert_eq!(coord.pending_request_count(), 0);

        let arc1 = match &c1[0].outcome {
            Ok(s) => Arc::clone(s),
            Err(e) => panic!("unexpected error: {e}"),
        };
        let arc2 = match &c2[0].outcome {
            Ok(s) => Arc::clone(s),
            Err(e) => panic!("unexpected error: {e}"),
        };
        assert!(Arc::ptr_eq(&arc1, &arc2));

        // A new document sees the cached shared Arc<str> without a second fetch.
        match coord.request_module(frame1_doc2, DynamicImportCaller::ClassicScript) {
            ModuleRequestDisposition::Cached { source, .. } => {
                assert!(Arc::ptr_eq(&arc1, &source));
            }
            other => panic!("expected Cached, got {other:?}"),
        }
    }

    #[test]
    fn failed_url_is_not_cached_and_retries_on_next_import() {
        let mut coord = AsyncModuleCoordinator::new();
        let url_key = key(1, Some(1), "https://example.test/flaky.js");

        // First import triggers fetch #1 and fails with network/HTTP error.
        assert!(matches!(
            coord.request_module(url_key.clone(), DynamicImportCaller::ModuleScript),
            ModuleRequestDisposition::FetchRequired { .. }
        ));
        let first_done = coord.complete_fetch(&url_key, Err("TypeError: HTTP 500".to_string()));
        assert_eq!(first_done.len(), 1);
        assert!(first_done[0].outcome.is_err());
        assert!(!coord.is_pending(&url_key));
        assert!(coord.source_cache().get(&url_key.resolved_url).is_none());

        // Second completion for the same failed fetch is a no-op (delivered once).
        assert!(
            coord
                .complete_fetch(&url_key, Err("duplicate".to_string()))
                .is_empty()
        );

        // Second import makes a brand-new fetch (#2) and succeeds with 200.
        assert!(matches!(
            coord.request_module(url_key.clone(), DynamicImportCaller::ModuleScript),
            ModuleRequestDisposition::FetchRequired { .. }
        ));
        let ok_src: Arc<str> = Arc::from("export const value = 42;");
        let second_done = coord.complete_fetch(&url_key, Ok(Arc::clone(&ok_src)));
        assert_eq!(second_done.len(), 1);
        assert_eq!(second_done[0].outcome, Ok(ok_src));
        assert!(coord.source_cache().get(&url_key.resolved_url).is_some());
    }

    #[test]
    fn routes_evaluation_errors_by_origin() {
        let mut coord = AsyncModuleCoordinator::new();
        let static_key = key(1, Some(1), "https://example.test/static-throw.js");
        let dyn_key = key(1, Some(1), "https://example.test/dyn-throw.js");

        let r_static =
            coord.record_eval_error(ModuleRequestOrigin::StaticScript, static_key, "boom");
        assert_eq!(r_static.target, ModuleEvalErrorTarget::WindowOnError);

        let r_dyn = coord.record_eval_error(
            ModuleRequestOrigin::DynamicImport(DynamicImportCaller::EventHandler),
            dyn_key,
            "reject",
        );
        assert_eq!(r_dyn.target, ModuleEvalErrorTarget::UnhandledRejection);

        let drained = coord.drain_eval_errors();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].target, ModuleEvalErrorTarget::WindowOnError);
        assert_eq!(drained[1].target, ModuleEvalErrorTarget::UnhandledRejection);
        assert!(coord.drain_eval_errors().is_empty());
    }
}
