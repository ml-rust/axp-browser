//! ES Modules (`<script type="module">`) and `<script type="importmap">` support for `boa_engine`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::module::{Module, ModuleLoader, Referrer};
use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, Source};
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
    /// UTF-8 JavaScript module source text.
    pub source: String,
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
        source: impl Into<String>,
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

    /// Parse a `<script type="importmap">` JSON payload and merge it into `self`.
    pub fn merge_json(&mut self, json: &str) -> Result<(), CoreEngineError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|err| CoreEngineError::Script(format!("invalid importmap JSON: {err}")))?;
        let Some(root) = value.as_object() else {
            return Err(CoreEngineError::Script(
                "importmap JSON must be an object".to_owned(),
            ));
        };
        if let Some(imports_val) = root.get("imports") {
            let map = parse_specifier_map(imports_val, "imports")?;
            self.imports.extend(map);
        }
        if let Some(scopes_val) = root.get("scopes") {
            let Some(scopes_obj) = scopes_val.as_object() else {
                return Err(CoreEngineError::Script(
                    "importmap `scopes` must be an object".to_owned(),
                ));
            };
            for (scope_prefix, scope_map_val) in scopes_obj {
                let scope_map = parse_specifier_map(scope_map_val, scope_prefix)?;
                self.scopes
                    .entry(scope_prefix.clone())
                    .or_default()
                    .extend(scope_map);
            }
        }
        Ok(())
    }

    /// Resolve `specifier` relative to an optional `referrer_url`.
    ///
    /// Checks matching `scopes` (longest prefix first), then top-level `imports`
    /// (exact match, then longest trailing-`/` prefix match), and finally falls
    /// back to URL resolution against `referrer_url` when present.
    #[must_use]
    pub fn resolve(&self, specifier: &str, referrer_url: Option<&str>) -> Option<String> {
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
                if let Some(resolved) = resolve_in_map(scope_map, specifier) {
                    return Some(resolve_target_url(&resolved, referrer_url));
                }
            }
        }

        if let Some(resolved) = resolve_in_map(&self.imports, specifier) {
            return Some(resolve_target_url(&resolved, referrer_url));
        }

        if Url::parse(specifier).is_ok() {
            return Some(specifier.to_owned());
        }
        if specifier.starts_with("./") || specifier.starts_with("../") || specifier.starts_with('/')
        {
            return Some(resolve_target_url(specifier, referrer_url));
        }
        None
    }
}

fn parse_specifier_map(
    value: &Value,
    label: &str,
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
        out.insert(key.clone(), target_str.to_owned());
    }
    Ok(out)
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
    best_prefix.map(|(prefix, target)| format!("{target}{}", &specifier[prefix.len()..]))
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

/// Custom `boa_engine` [`ModuleLoader`] backed by an [`ImportMap`] and in-memory module cache.
pub(crate) struct ImportMapModuleLoader {
    import_map: Rc<RefCell<ImportMap>>,
    sources: Rc<RefCell<HashMap<String, ModuleFetchResponse>>>,
    modules: Rc<RefCell<HashMap<String, Module>>>,
    in_progress: Rc<RefCell<HashSet<String>>>,
    fetched_count: Rc<RefCell<usize>>,
    fetcher: Option<Rc<dyn ModuleFetcher>>,
    base_url: Option<String>,
}

impl ImportMapModuleLoader {
    /// Create a new loader scoped to an optional document `base_url`.
    pub(crate) fn new(base_url: Option<String>) -> Self {
        Self {
            import_map: Rc::new(RefCell::new(ImportMap::new())),
            sources: Rc::new(RefCell::new(HashMap::new())),
            modules: Rc::new(RefCell::new(HashMap::new())),
            in_progress: Rc::new(RefCell::new(HashSet::new())),
            fetched_count: Rc::new(RefCell::new(0)),
            fetcher: None,
            base_url,
        }
    }

    /// Return a shared handle to the underlying [`ImportMap`].
    pub(crate) fn import_map(&self) -> Rc<RefCell<ImportMap>> {
        Rc::clone(&self.import_map)
    }

    /// Attach a pluggable [`ModuleFetcher`] for uncached external module URLs.
    pub(crate) fn set_fetcher(&mut self, fetcher: Rc<dyn ModuleFetcher>) {
        self.fetcher = Some(fetcher);
    }

    /// Register JavaScript module source text under a resolved specifier key.
    #[cfg(test)]
    pub(crate) fn register_source(&self, url: impl Into<String>, source: impl Into<String>) {
        self.register_source_with_cors(url, source, None);
    }

    /// Register JavaScript module source text with an optional CORS allow-origin header.
    pub(crate) fn register_source_with_cors(
        &self,
        url: impl Into<String>,
        source: impl Into<String>,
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

    /// Update the loader's `base_url` if it was previously unset or changed.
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

    /// Return source text for `resolved`, enforcing cycle detection, fetch cap, and CORS.
    pub(crate) fn fetch_module_source(&self, resolved: &str) -> Result<String, CoreEngineError> {
        if self
            .in_progress
            .try_borrow()
            .map_err(|_| CoreEngineError::Script("module cycle set re-entrancy error".to_owned()))?
            .contains(resolved)
        {
            return Err(CoreEngineError::Script(format!(
                "cyclic module dependency detected: `{resolved}`"
            )));
        }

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

        let resp = fetcher.fetch(resolved)?;
        if !same_origin_or_cors(
            self.base_url.as_deref(),
            resolved,
            resp.allow_origin.as_deref(),
        ) {
            return Err(CoreEngineError::Script(format!(
                "CORS policy blocked module load: `{resolved}`"
            )));
        }
        let source = resp.source.clone();
        if let Ok(mut guard) = self.sources.try_borrow_mut() {
            guard.insert(resolved.to_owned(), resp);
        }
        Ok(source)
    }

    fn mark_in_progress(&self, url: &str) {
        if let Ok(mut guard) = self.in_progress.try_borrow_mut() {
            guard.insert(url.to_owned());
        }
    }

    fn unmark_in_progress(&self, url: &str) {
        if let Ok(mut guard) = self.in_progress.try_borrow_mut() {
            guard.remove(url);
        }
    }
    fn clear_in_progress(&self) {
        if let Ok(mut guard) = self.in_progress.try_borrow_mut() {
            guard.clear();
        }
    }
}

impl ModuleLoader for ImportMapModuleLoader {
    async fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        specifier: JsString,
        context: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        let spec_str = specifier.to_std_string_escaped();
        let ref_url = referrer
            .path()
            .and_then(|p| p.to_str())
            .or(self.base_url.as_deref());

        let resolved = self
            .resolve_specifier(&spec_str, ref_url)
            .map_err(|err| JsNativeError::typ().with_message(err.to_string()))?;

        if let Some(cached) = self
            .modules
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("module cache re-entrancy error"))?
            .get(&resolved)
            .cloned()
        {
            return Ok(cached);
        }

        if self
            .in_progress
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("module cycle set re-entrancy error"))?
            .contains(&resolved)
        {
            return Err(JsNativeError::typ()
                .with_message(format!("cyclic module dependency detected: `{resolved}`"))
                .into());
        }

        let source_text = self
            .fetch_module_source(&resolved)
            .map_err(|err| JsNativeError::typ().with_message(err.to_string()))?;

        self.mark_in_progress(&resolved);
        let parsed = {
            let mut ctx = context
                .try_borrow_mut()
                .map_err(|_| JsNativeError::error().with_message("JS context re-entrancy error"))?;
            let src = Source::from_bytes(source_text.as_bytes())
                .with_path(std::path::Path::new(resolved.as_str()));
            Module::parse(src, None, &mut ctx)
        };
        let module = match parsed {
            Ok(m) => m,
            Err(err) => {
                self.unmark_in_progress(&resolved);
                return Err(err);
            }
        };
        if let Ok(mut cache) = self.modules.try_borrow_mut() {
            cache.insert(resolved.clone(), module.clone());
        }
        self.unmark_in_progress(&resolved);
        Ok(module)
    }
}

/// Parse, load, link, and evaluate an ES module source string on `context`.
#[cfg(test)]
pub(crate) fn evaluate_module_source(
    source: &str,
    path: Option<&str>,
    state: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    evaluate_module_source_with_loader(source, path, None, state, context, watchdog)
}

/// Parse, load, link, and evaluate an ES module source string with explicit cycle tracking.
pub(crate) fn evaluate_module_source_with_loader(
    source: &str,
    path: Option<&str>,
    loader: Option<&Rc<ImportMapModuleLoader>>,
    state: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    let src = match path {
        Some(p) => Source::from_bytes(source.as_bytes()).with_path(std::path::Path::new(p)),
        None => Source::from_bytes(source.as_bytes()),
    };
    let module = Module::parse(src, None, context)
        .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
    if let (Some(ldr), Some(p)) = (loader, path) {
        ldr.mark_in_progress(p);
    }
    let promise = module.load_link_evaluate(context);
    let drain_res = drain_all_microtasks_watched(state, context, watchdog);
    if let Some(ldr) = loader {
        ldr.clear_in_progress();
    }
    drain_res?;
    match promise.state() {
        PromiseState::Rejected(reason) => Err(CoreEngineError::Script(
            JsError::from_opaque(reason).to_string(),
        )),
        PromiseState::Pending => Err(CoreEngineError::Script(
            "module evaluation promise remained pending".to_owned(),
        )),
        PromiseState::Fulfilled(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::js::backend::{JsLimits, configure_context_limits};
    use crate::js::dom_bridge::install_dom_globals;
    use crate::js::runtime::execute_document_scripts;
    use std::collections::HashMap;

    #[test]
    fn import_map_resolves_bare_prefix_and_scoped_specifiers() {
        let mut map = ImportMap::new();
        map.merge_json(
            r#"{
                "imports": {
                    "lodash": "/vendor/lodash.js",
                    "pkg/": "https://cdn.example.test/pkg/"
                },
                "scopes": {
                    "https://app.example.test/admin/": {
                        "lodash": "https://cdn.example.test/lodash-admin.js"
                    }
                }
            }"#,
        )
        .expect("parse importmap");

        assert_eq!(
            map.resolve("lodash", Some("https://app.example.test/index.html"))
                .as_deref(),
            Some("https://app.example.test/vendor/lodash.js")
        );
        assert_eq!(
            map.resolve("lodash", Some("https://app.example.test/admin/page.html"))
                .as_deref(),
            Some("https://cdn.example.test/lodash-admin.js")
        );
        assert_eq!(
            map.resolve("pkg/sub/util.js", Some("https://app.example.test/"))
                .as_deref(),
            Some("https://cdn.example.test/pkg/sub/util.js")
        );
        assert_eq!(
            map.resolve("unknown-bare", Some("https://app.example.test/")),
            None
        );
    }

    #[test]
    fn module_loader_resolves_bare_import_via_import_map() {
        let loader = Rc::new(ImportMapModuleLoader::new(Some(
            "https://example.test/".to_owned(),
        )));
        loader
            .import_map()
            .borrow_mut()
            .merge_json(r#"{"imports":{"greeting":"https://example.test/mod/greeting.js"}}"#)
            .expect("merge importmap");
        loader.register_source(
            "https://example.test/mod/greeting.js",
            "export const hello = 'from-module';",
        );

        let mut context = Context::builder()
            .module_loader(Rc::clone(&loader))
            .build()
            .expect("build context with module loader");
        let limits = JsLimits::default();
        configure_context_limits(&mut context, limits);
        let dom = parse_html_chunked(r#"<html><body><div id="out">init</div></body></html>"#);
        let shared = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            limits,
            Some("https://example.test/".to_owned()),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
        )));
        install_dom_globals(&mut context, Rc::clone(&shared)).expect("install globals");

        evaluate_module_source(
            "import { hello } from 'greeting'; document.getElementById('out').textContent = hello;",
            Some("https://example.test/inline.js"),
            &shared,
            &mut context,
            None,
        )
        .expect("evaluate module");

        drop(context);
        let guard = shared.borrow();
        let slot = guard
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(guard.dom.text_content(slot.slot_index), "from-module");
    }

    #[test]
    fn module_loader_handles_diamond_dependency_without_false_cycle() {
        let loader = Rc::new(ImportMapModuleLoader::new(Some(
            "https://example.test/".to_owned(),
        )));
        loader.register_source("https://example.test/shared.js", "export const value = 21;");
        loader.register_source(
            "https://example.test/left.js",
            "import { value } from './shared.js'; export const left = value;",
        );
        loader.register_source(
            "https://example.test/right.js",
            "import { value } from './shared.js'; export const right = value;",
        );

        let mut context = Context::builder()
            .module_loader(Rc::clone(&loader))
            .build()
            .expect("build context with module loader");
        let limits = JsLimits::default();
        configure_context_limits(&mut context, limits);
        let dom = parse_html_chunked(r#"<html><body><div id="out">init</div></body></html>"#);
        let shared = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            limits,
            Some("https://example.test/".to_owned()),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
        )));
        install_dom_globals(&mut context, Rc::clone(&shared)).expect("install globals");

        evaluate_module_source_with_loader(
            "import { left } from './left.js'; import { right } from './right.js'; document.getElementById('out').textContent = String(left + right);",
            Some("https://example.test/entry.js"),
            Some(&loader),
            &shared,
            &mut context,
            None,
        )
        .expect("evaluate diamond module graph");

        drop(context);
        let guard = shared.borrow();
        let slot = guard
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(guard.dom.text_content(slot.slot_index), "42");
    }

    #[test]
    fn document_executes_inline_module_script_and_importmap() {
        let html = r#"<!doctype html><html><body>
            <div id="out">init</div>
            <script type="importmap">{"imports":{"app":"https://example.test/app.js"}}</script>
            <script type="module">
                const value = 'module-ok';
                document.getElementById('out').textContent = value;
            </script>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let outcome = execute_document_scripts(&mut dom, JsLimits::default()).expect("run scripts");
        assert!(outcome.dom_mutated);
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(dom.text_content(slot.slot_index), "module-ok");
    }
}
