//! ES Modules (`<script type="module">`) and `<script type="importmap">` support for `ecmar`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use ecmar::{EcmaError, EcmaResult, ModuleLoader, ModuleSource, Vm};
use serde_json::Value;
use url::Url;

use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::DomBridgeState;
use crate::js::runtime::drain_all_microtasks_watched;

/// Maximum number of external modules fetched in a single script execution context.
pub const MAX_MODULES: usize = 256;

/// Response returned by a [`ModuleFetcher`] for an external ES module URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleFetchResponse {
    /// UTF-8 JavaScript module source text (shared across caches without duplicating bytes).
    pub source: Arc<str>,
    /// Optional `Access-Control-Allow-Origin` response header value.
    pub allow_origin: Option<String>,
}

/// Pluggable fetcher supplying external ES module sources to the JS module loader.
pub trait ModuleFetcher {
    /// Fetch module source text and optional CORS header for `url`.
    fn fetch(&self, url: &str) -> Result<ModuleFetchResponse, CoreEngineError>;
}

/// In-memory [`ModuleFetcher`] backed by a map of resolved URLs to responses.
#[derive(Debug, Clone, Default)]
pub struct MapModuleFetcher {
    entries: HashMap<String, ModuleFetchResponse>,
}

impl MapModuleFetcher {
    /// Create an empty map-backed module fetcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a module response under `url`.
    pub fn insert(
        &mut self,
        url: impl Into<String>,
        source: impl Into<Arc<str>>,
        allow_origin: Option<String>,
    ) {
        self.entries.insert(
            url.into(),
            ModuleFetchResponse {
                source: source.into(),
                allow_origin,
            },
        );
    }
}

impl ModuleFetcher for MapModuleFetcher {
    fn fetch(&self, url: &str) -> Result<ModuleFetchResponse, CoreEngineError> {
        self.entries
            .get(url)
            .cloned()
            .ok_or_else(|| CoreEngineError::Script(format!("module not found: `{url}`")))
    }
}

/// Return whether loading `target_url` from `base_url` satisfies same-origin or CORS checks.
#[must_use]
pub fn same_origin_or_cors(
    base_url: Option<&str>,
    target_url: &str,
    allow_origin: Option<&str>,
) -> bool {
    let Ok(target) = Url::parse(target_url) else {
        return false;
    };
    let Some(base) = base_url.and_then(|u| Url::parse(u).ok()) else {
        return allow_origin.is_some_and(|v| v.trim() == "*");
    };
    if base.origin() == target.origin() {
        return true;
    }
    let Some(header) = allow_origin.map(str::trim) else {
        return false;
    };
    if header == "*" {
        return true;
    }
    let base_origin = base.origin().ascii_serialization();
    header.eq_ignore_ascii_case(&base_origin)
}

/// Document `<script>` element discovered in tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScriptItem {
    /// Classic inline JavaScript `<script>`.
    Classic(String),
    /// Inline ES module `<script type="module">`.
    Module(String),
    /// Inline import map `<script type="importmap">`.
    ImportMap(String),
    /// External ES module `<script type="module" src="...">`.
    ExternalModule {
        /// Raw `src` attribute value.
        src: String,
        /// Optional `crossorigin` attribute value.
        crossorigin: Option<String>,
    },
}

/// Parsed W3C import map (`imports` and optional `scopes`) for resolving module specifiers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportMap {
    /// Top-level specifier mappings (`specifier` or prefix ending in `/` -> target URL).
    pub imports: BTreeMap<String, String>,
    /// Scoped specifier mappings keyed by scope URL prefix.
    pub scopes: BTreeMap<String, BTreeMap<String, String>>,
}

impl ImportMap {
    /// Create an empty import map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return whether this import map has no `imports` or `scopes` entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.imports.is_empty() && self.scopes.is_empty()
    }

    /// Merge all `imports` and `scopes` entries from `other` into `self`.
    pub fn merge(&mut self, other: &Self) {
        for (key, target) in &other.imports {
            self.imports.insert(key.clone(), target.clone());
        }
        for (scope, map) in &other.scopes {
            let entry = self.scopes.entry(scope.clone()).or_default();
            for (key, target) in map {
                entry.insert(key.clone(), target.clone());
            }
        }
    }

    /// Parse a `<script type="importmap">` JSON payload and merge it into `self`.
    pub fn merge_json(&mut self, json: &str) -> Result<(), CoreEngineError> {
        self.merge_json_with_base(json, None)
    }

    /// Parse a `<script type="importmap">` JSON payload, resolving relative target URLs
    /// and scope prefixes against `base_url` per WHATWG Import Maps.
    pub fn merge_json_with_base(
        &mut self,
        json: &str,
        base_url: Option<&str>,
    ) -> Result<(), CoreEngineError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|err| CoreEngineError::Script(format!("invalid importmap JSON: {err}")))?;
        let Some(root) = value.as_object() else {
            return Err(CoreEngineError::Script(
                "importmap JSON must be an object".to_owned(),
            ));
        };
        if let Some(imports_val) = root.get("imports") {
            let map = parse_specifier_map(imports_val, "imports", base_url)?;
            self.imports.extend(map);
        }
        if let Some(scopes_val) = root.get("scopes") {
            let Some(scopes_obj) = scopes_val.as_object() else {
                return Err(CoreEngineError::Script(
                    "importmap `scopes` must be an object".to_owned(),
                ));
            };
            for (scope_prefix, scope_map_val) in scopes_obj {
                let normalized_scope = if base_url.is_some() {
                    resolve_target_url(scope_prefix, base_url)
                } else {
                    scope_prefix.clone()
                };
                let scope_map = parse_specifier_map(scope_map_val, scope_prefix, base_url)?;
                self.scopes
                    .entry(normalized_scope)
                    .or_default()
                    .extend(scope_map);
            }
        }
        Ok(())
    }

    /// Resolve `specifier` relative to an optional `referrer_url`.
    #[must_use]
    pub fn resolve(&self, specifier: &str, referrer_url: Option<&str>) -> Option<String> {
        let is_url_like = Url::parse(specifier).is_ok()
            || specifier.starts_with("./")
            || specifier.starts_with("../")
            || specifier.starts_with('/');
        let normalized_spec = is_url_like.then(|| resolve_target_url(specifier, referrer_url));

        if let Some(referrer) = referrer_url {
            let mut matching_scopes: Vec<(&str, &BTreeMap<String, String>)> = self
                .scopes
                .iter()
                .filter(|(prefix, _)| {
                    referrer == prefix.as_str()
                        || (prefix.ends_with('/') && referrer.starts_with(prefix.as_str()))
                })
                .map(|(prefix, map)| (prefix.as_str(), map))
                .collect();
            matching_scopes.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
            for (_, scope_map) in matching_scopes {
                if let Some(resolved) =
                    resolve_in_map_with_normalized(scope_map, specifier, normalized_spec.as_deref())
                {
                    return Some(resolve_target_url(&resolved, referrer_url));
                }
            }
        }

        if let Some(resolved) =
            resolve_in_map_with_normalized(&self.imports, specifier, normalized_spec.as_deref())
        {
            return Some(resolve_target_url(&resolved, referrer_url));
        }

        normalized_spec
    }
}

fn parse_specifier_map(
    value: &Value,
    label: &str,
    base_url: Option<&str>,
) -> Result<BTreeMap<String, String>, CoreEngineError> {
    let Some(obj) = value.as_object() else {
        return Err(CoreEngineError::Script(format!(
            "importmap `{label}` must be an object"
        )));
    };
    let mut out = BTreeMap::new();
    for (key, target) in obj {
        let Some(target_str) = target.as_str() else {
            return Err(CoreEngineError::Script(format!(
                "importmap `{label}` entry `{key}` must be a string"
            )));
        };
        let resolved_key = if base_url.is_some()
            && (key.starts_with("./") || key.starts_with("../") || key.starts_with('/'))
        {
            resolve_target_url(key, base_url)
        } else {
            key.clone()
        };
        let resolved_target = if base_url.is_some() {
            resolve_target_url(target_str, base_url)
        } else {
            target_str.to_owned()
        };
        if resolved_key.ends_with('/') && !resolved_target.ends_with('/') {
            continue;
        }
        out.insert(resolved_key, resolved_target);
    }
    Ok(out)
}

fn resolve_in_map_with_normalized(
    map: &BTreeMap<String, String>,
    specifier: &str,
    normalized_spec: Option<&str>,
) -> Option<String> {
    resolve_in_map(map, specifier)
        .or_else(|| normalized_spec.and_then(|ns| resolve_in_map(map, ns)))
}

fn resolve_in_map(map: &BTreeMap<String, String>, specifier: &str) -> Option<String> {
    if let Some(exact) = map.get(specifier) {
        return Some(exact.clone());
    }
    let mut best_prefix: Option<(&str, &str)> = None;
    for (prefix, target) in map {
        if prefix.ends_with('/')
            && specifier.starts_with(prefix.as_str())
            && best_prefix.is_none_or(|(prev, _)| prefix.len() > prev.len())
        {
            best_prefix = Some((prefix.as_str(), target.as_str()));
        }
    }
    best_prefix.map(|(prefix, target)| {
        let joined = format!("{target}{}", &specifier[prefix.len()..]);
        Url::parse(&joined).map_or(joined, |u| u.to_string())
    })
}

fn resolve_target_url(target: &str, referrer_url: Option<&str>) -> String {
    if Url::parse(target).is_ok() {
        return target.to_owned();
    }
    if let Some(base) = referrer_url.and_then(|u| Url::parse(u).ok())
        && let Ok(joined) = base.join(target)
    {
        return joined.to_string();
    }
    target.to_owned()
}

type PendingModuleRequests = Rc<RefCell<Vec<(String, Option<String>)>>>;

/// Custom `ecmar` [`ModuleLoader`] backed by an [`ImportMap`] and in-memory module cache.
#[derive(Clone)]
pub(crate) struct ImportMapModuleLoader {
    import_map: Rc<RefCell<ImportMap>>,
    sources: Rc<RefCell<HashMap<String, ModuleFetchResponse>>>,
    fetched_count: Rc<RefCell<usize>>,
    missing_module_urls: Rc<RefCell<Vec<String>>>,
    pending_requests: PendingModuleRequests,
    async_mode: Rc<Cell<bool>>,
    fetcher: Option<Rc<dyn ModuleFetcher>>,
    base_url: Option<String>,
}

impl ImportMapModuleLoader {
    /// Create a new loader scoped to an optional document `base_url`.
    pub(crate) fn new(base_url: Option<String>) -> Self {
        Self {
            import_map: Rc::new(RefCell::new(ImportMap::new())),
            sources: Rc::new(RefCell::new(HashMap::new())),
            fetched_count: Rc::new(RefCell::new(0)),
            missing_module_urls: Rc::new(RefCell::new(Vec::new())),
            pending_requests: Rc::new(RefCell::new(Vec::new())),
            async_mode: Rc::new(Cell::new(false)),
            fetcher: None,
            base_url,
        }
    }

    /// Enable or disable asynchronous `ModuleSource::Pending` responses from `request`.
    pub(crate) fn set_async_mode(&self, enabled: bool) {
        self.async_mode.set(enabled);
    }

    /// Return whether this loader defers uncached module loads as `ModuleSource::Pending`.
    pub(crate) fn is_async_mode(&self) -> bool {
        self.async_mode.get()
    }

    /// Remove and return all pending `(resolved_key, import_type)` requests matching `resolved_url`
    /// (including iframe-scoped keys whose un-scoped URL equals `resolved_url`).
    pub(crate) fn take_matching_pending_requests(
        &self,
        resolved_url: &str,
    ) -> Vec<(String, Option<String>)> {
        let Ok(mut guard) = self.pending_requests.try_borrow_mut() else {
            return Vec::new();
        };
        let mut matched = Vec::new();
        let mut remaining = Vec::with_capacity(guard.len());
        for (full_key, import_type) in guard.drain(..) {
            let (_, real) = split_iframe_module_scope(&full_key);
            if real == resolved_url || full_key == resolved_url {
                matched.push((full_key, import_type));
            } else {
                remaining.push((full_key, import_type));
            }
        }
        *guard = remaining;
        matched
    }

    fn record_pending_request(&self, resolved: &str, import_type: Option<&str>) {
        if let Ok(mut guard) = self.pending_requests.try_borrow_mut()
            && guard.len() < MAX_MODULES
            && !guard
                .iter()
                .any(|(u, ty)| u == resolved && ty.as_deref() == import_type)
        {
            guard.push((resolved.to_owned(), import_type.map(str::to_owned)));
        }
    }

    /// Drain resolved module URLs requested via `load` that were absent from the cache.
    pub(crate) fn take_missing_module_urls(&self) -> Vec<String> {
        self.missing_module_urls
            .try_borrow_mut()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    fn record_missing_module_url(&self, resolved: &str) {
        let trimmed = resolved.trim();
        if trimmed.is_empty()
            || trimmed
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:") || p.eq_ignore_ascii_case("blob:"))
        {
            return;
        }
        if let Ok(mut guard) = self.missing_module_urls.try_borrow_mut()
            && guard.len() < MAX_MODULES
            && !guard.iter().any(|u| u == trimmed)
        {
            guard.push(trimmed.to_owned());
        }
    }

    /// Return a shared handle to the underlying [`ImportMap`].
    pub(crate) fn import_map(&self) -> Rc<RefCell<ImportMap>> {
        Rc::clone(&self.import_map)
    }

    /// Merge entries from `other` into this loader's [`ImportMap`].
    pub(crate) fn merge_import_map(&self, other: &ImportMap) {
        if let Ok(mut guard) = self.import_map.try_borrow_mut() {
            guard.merge(other);
        }
    }

    /// Attach a pluggable [`ModuleFetcher`] for uncached external module URLs.
    pub(crate) fn set_fetcher(&mut self, fetcher: Rc<dyn ModuleFetcher>) {
        self.fetcher = Some(fetcher);
    }

    /// Register JavaScript module source text with an optional CORS allow-origin header.
    pub(crate) fn register_source_with_cors(
        &self,
        url: impl Into<String>,
        source: impl Into<Arc<str>>,
        allow_origin: Option<String>,
    ) {
        if let Ok(mut guard) = self.sources.try_borrow_mut() {
            guard.insert(
                url.into(),
                ModuleFetchResponse {
                    source: source.into(),
                    allow_origin,
                },
            );
        }
    }

    /// Merge pre-fetched module sources into this loader's cache.
    pub(crate) fn register_sources_from_map(&self, sources: &HashMap<String, ModuleFetchResponse>) {
        if let Ok(mut guard) = self.sources.try_borrow_mut() {
            for (url, resp) in sources {
                guard.entry(url.clone()).or_insert_with(|| resp.clone());
            }
        }
    }

    /// Resolve `specifier` using the import map and optional `referrer_url`.
    pub(crate) fn resolve_specifier(
        &self,
        specifier: &str,
        referrer_url: Option<&str>,
    ) -> Result<String, CoreEngineError> {
        let base = referrer_url.or(self.base_url.as_deref());
        self.import_map
            .try_borrow()
            .map_err(|_| CoreEngineError::Script("import map re-entrancy error".to_owned()))?
            .resolve(specifier, base)
            .ok_or_else(|| {
                CoreEngineError::Script(format!("cannot resolve module specifier `{specifier}`"))
            })
    }

    /// Return source text for `resolved`, enforcing fetch cap and CORS.
    pub(crate) fn fetch_module_source(&self, resolved: &str) -> Result<Arc<str>, CoreEngineError> {
        if let Some(entry) = self
            .sources
            .try_borrow()
            .map_err(|_| CoreEngineError::Script("module source re-entrancy error".to_owned()))?
            .get(resolved)
            .cloned()
        {
            if !same_origin_or_cors(
                self.base_url.as_deref(),
                resolved,
                entry.allow_origin.as_deref(),
            ) {
                return Err(CoreEngineError::Script(format!(
                    "CORS policy blocked module load: `{resolved}`"
                )));
            }
            return Ok(entry.source);
        }

        let Some(ref fetcher) = self.fetcher else {
            self.record_missing_module_url(resolved);
            return Err(CoreEngineError::Script(format!(
                "module not found: `{resolved}`"
            )));
        };
        let mut count = self
            .fetched_count
            .try_borrow_mut()
            .map_err(|_| CoreEngineError::Script("module counter re-entrancy error".to_owned()))?;
        if *count >= MAX_MODULES {
            return Err(CoreEngineError::Script(format!(
                "module fetch limit exceeded (max {MAX_MODULES})"
            )));
        }
        *count = count.saturating_add(1);
        drop(count);

        let resp = match fetcher.fetch(resolved) {
            Ok(resp) => resp,
            Err(err) => {
                self.record_missing_module_url(resolved);
                return Err(err);
            }
        };
        if !same_origin_or_cors(
            self.base_url.as_deref(),
            resolved,
            resp.allow_origin.as_deref(),
        ) {
            return Err(CoreEngineError::Script(format!(
                "CORS policy blocked module load: `{resolved}`"
            )));
        }
        let source = Arc::clone(&resp.source);
        if let Ok(mut guard) = self.sources.try_borrow_mut() {
            guard.insert(resolved.to_owned(), resp);
        }
        Ok(source)
    }
}

const IFRAME_MODULE_SCOPE_PREFIX: &str = "axp-frame://";

/// Scope a child-iframe ES module URL by browsing-context identity `(iframe_slot, generation)`
/// so recreated or sibling iframes loading the same URL do not collide in the shared VM module map.
pub(crate) fn scope_iframe_module_url(iframe_slot: u32, generation: u32, url: &str) -> String {
    let (_, raw) = split_iframe_module_scope(url);
    format!("{IFRAME_MODULE_SCOPE_PREFIX}{iframe_slot}/{generation}|{raw}")
}

fn split_iframe_module_scope(spec: &str) -> (Option<&str>, &str) {
    if spec.starts_with(IFRAME_MODULE_SCOPE_PREFIX)
        && let Some(pipe) = spec.find('|')
    {
        return (Some(&spec[..=pipe]), &spec[pipe + 1..]);
    }
    (None, spec)
}

impl ModuleLoader for ImportMapModuleLoader {
    fn resolve(&self, specifier: &str, referrer: &str) -> EcmaResult<String> {
        let (scope, real_referrer) = split_iframe_module_scope(referrer);
        let (_, real_spec) = split_iframe_module_scope(specifier);
        let ref_opt = if real_referrer.is_empty() {
            self.base_url.as_deref()
        } else {
            Some(real_referrer)
        };
        let resolved = self
            .resolve_specifier(real_spec, ref_opt)
            .map_err(|err| EcmaError::TypeError(err.to_string()))?;
        Ok(match scope {
            Some(prefix) => format!("{prefix}{resolved}"),
            None => resolved,
        })
    }

    fn load(&self, resolved: &str, _import_type: Option<&str>) -> EcmaResult<String> {
        let (_, real_resolved) = split_iframe_module_scope(resolved);
        self.fetch_module_source(real_resolved)
            .map(|src| src.as_ref().to_owned())
            .map_err(|err| EcmaError::TypeError(err.to_string()))
    }

    fn request(&self, resolved: &str, import_type: Option<&str>) -> EcmaResult<ModuleSource> {
        let (_, real_resolved) = split_iframe_module_scope(resolved);
        if let Ok(guard) = self.sources.try_borrow()
            && let Some(entry) = guard.get(real_resolved)
        {
            if !same_origin_or_cors(
                self.base_url.as_deref(),
                real_resolved,
                entry.allow_origin.as_deref(),
            ) {
                return Err(EcmaError::TypeError(format!(
                    "CORS policy blocked module load: `{real_resolved}`"
                )));
            }
            return Ok(ModuleSource::Ready(entry.source.as_ref().to_owned()));
        }
        if self.fetcher.is_none() && self.is_async_mode() {
            let trimmed = real_resolved.trim();
            if trimmed.is_empty()
                || trimmed.get(..5).is_some_and(|p| {
                    p.eq_ignore_ascii_case("data:") || p.eq_ignore_ascii_case("blob:")
                })
            {
                return Err(EcmaError::TypeError(format!(
                    "module not found: `{real_resolved}`"
                )));
            }
            self.record_missing_module_url(trimmed);
            self.record_pending_request(resolved, import_type);
            return Ok(ModuleSource::Pending);
        }
        self.fetch_module_source(real_resolved)
            .map(|src| ModuleSource::Ready(src.as_ref().to_owned()))
            .map_err(|err| EcmaError::TypeError(err.to_string()))
    }
}

/// Dispatch `window.onerror` for a static module evaluation error on the active window.
pub(crate) fn report_module_eval_error(vm: &mut Vm, entry_url: &str, err_msg: &str) {
    let onerror_cb = vm
        .get_global("onerror")
        .filter(|&v| crate::js::iframe_lifecycle::is_callable(v))
        .or_else(|| {
            let win = vm.get_global("window")?.as_handle()?;
            crate::js::ecmar_rt::get_prop(vm, win, "onerror")
                .ok()
                .filter(|&v| crate::js::iframe_lifecycle::is_callable(v))
        });
    let Some(cb) = onerror_cb else {
        return;
    };
    let this_val = vm
        .get_global("window")
        .unwrap_or_else(crate::js::ecmar_rt::js_undef);
    let (Ok(msg), Ok(src)) = (
        crate::js::ecmar_rt::js_str(vm, err_msg),
        crate::js::ecmar_rt::js_str(vm, entry_url),
    ) else {
        return;
    };
    let zero = crate::js::ecmar_rt::js_num(0.0);
    let _ = vm.call_value(cb, this_val, &[msg, src, zero, zero, msg]);
}

/// Parse, load, link, and evaluate an ES module source string (supporting cyclic graphs).
///
/// The caller installs `loader` on the `Realm`/`Vm` before calling this function.
/// In async mode (`loader.is_async_mode()`), this uses `Vm::start_module` followed by
/// an explicit microtask drain.
pub(crate) fn evaluate_module_source_with_loader(
    source: &str,
    path: Option<&str>,
    loader: Option<&Rc<ImportMapModuleLoader>>,
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    let entry_url = path.unwrap_or("inline://module.js");
    if loader.is_some_and(|l| l.is_async_mode()) {
        let promise = vm
            .start_module(entry_url, source)
            .map_err(|err| CoreEngineError::Script(err.to_string()))?;
        let drain_res = drain_all_microtasks_watched(state, vm, watchdog);
        if let Some(reason) = crate::js::ecmar_rt::rejected_promise_reason(vm, promise) {
            report_module_eval_error(vm, entry_url, &reason);
            let _ = drain_res;
            return Err(CoreEngineError::Script(reason));
        }
        drain_res?;
        return Ok(());
    }
    let eval_res = vm
        .eval_module(entry_url, source)
        .map(|_| ())
        .map_err(|err| CoreEngineError::Script(err.to_string()));
    let drain_res = drain_all_microtasks_watched(state, vm, watchdog);
    if let Err(ref err) = eval_res {
        report_module_eval_error(vm, entry_url, &err.to_string());
    }
    eval_res?;
    drain_res?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iframe_module_scope_preserves_relative_resolution_and_isolates_generations() {
        let loader =
            ImportMapModuleLoader::new(Some("https://example.test/app/index.html".to_owned()));
        loader.register_source_with_cors(
            "https://example.test/app/dep.js",
            "export const value = 42;",
            None,
        );
        let gen1 = scope_iframe_module_url(7, 1, "https://example.test/app/main.js");
        let gen2 = scope_iframe_module_url(7, 2, "https://example.test/app/main.js");
        assert_ne!(gen1, gen2);
        let dep1 = loader.resolve("./dep.js", &gen1).expect("resolve gen1");
        let dep2 = loader.resolve("./dep.js", &gen2).expect("resolve gen2");
        assert_ne!(dep1, dep2);
        assert_eq!(
            loader.load(&dep1, None).expect("load dep1"),
            "export const value = 42;"
        );
        assert_eq!(
            loader.load(&dep2, None).expect("load dep2"),
            "export const value = 42;"
        );
    }

    #[test]
    fn import_map_resolves_exact_prefix_and_scopes_against_document_base_url() {
        let mut map = ImportMap::new();
        map.merge_json_with_base(
            r#"{
                "imports": {
                    "three": "../build/three.module.js",
                    "three/addons/": "./jsm/",
                    "pkg/": "/vendor/pkg/",
                    "pkg/sub/": "/vendor/pkg-sub-v2/"
                },
                "scopes": {
                    "./jsm/": {
                        "pkg": "/scoped/pkg-jsm.js"
                    },
                    "./jsm/controls/": {
                        "pkg": "/scoped/pkg-controls.js"
                    }
                }
            }"#,
            Some("https://example.test/examples/webgl_cube.html"),
        )
        .expect("parse importmap");

        // Exact match resolved against document base URL even from a nested referrer.
        assert_eq!(
            map.resolve(
                "three",
                Some("https://example.test/examples/jsm/controls/OrbitControls.js")
            )
            .as_deref(),
            Some("https://example.test/build/three.module.js")
        );

        // Trailing-slash prefix resolution.
        assert_eq!(
            map.resolve(
                "three/addons/controls/OrbitControls.js",
                Some("https://example.test/examples/webgl_cube.html")
            )
            .as_deref(),
            Some("https://example.test/examples/jsm/controls/OrbitControls.js")
        );

        // Longest trailing-slash prefix wins.
        assert_eq!(
            map.resolve(
                "pkg/sub/a.js",
                Some("https://example.test/examples/page.html")
            )
            .as_deref(),
            Some("https://example.test/vendor/pkg-sub-v2/a.js")
        );
        assert_eq!(
            map.resolve(
                "pkg/other.js",
                Some("https://example.test/examples/page.html")
            )
            .as_deref(),
            Some("https://example.test/vendor/pkg/other.js")
        );

        // Scopes: longest matching scope prefix wins over shorter scope.
        assert_eq!(
            map.resolve(
                "pkg",
                Some("https://example.test/examples/jsm/controls/OrbitControls.js")
            )
            .as_deref(),
            Some("https://example.test/scoped/pkg-controls.js")
        );
        assert_eq!(
            map.resolve(
                "pkg",
                Some("https://example.test/examples/jsm/loaders/GLTFLoader.js")
            )
            .as_deref(),
            Some("https://example.test/scoped/pkg-jsm.js")
        );
    }

    #[test]
    fn module_loader_shares_arc_str_allocations() {
        let shared: Arc<str> = Arc::from("export const answer = 42;");
        let mut map = HashMap::new();
        map.insert(
            "https://example.test/app.js".to_owned(),
            ModuleFetchResponse {
                source: Arc::clone(&shared),
                allow_origin: None,
            },
        );
        let loader = ImportMapModuleLoader::new(Some("https://example.test/".to_owned()));
        loader.register_sources_from_map(&map);
        let fetched = loader
            .fetch_module_source("https://example.test/app.js")
            .expect("fetch module source");
        assert!(Arc::ptr_eq(&shared, &fetched));
    }
}
