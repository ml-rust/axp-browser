//! ES Modules (`<script type="module">`) and `<script type="importmap">` support for `ecmar`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use ecmar::{EcmaError, EcmaResult, ModuleLoader, Vm};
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

/// Custom `ecmar` [`ModuleLoader`] backed by an [`ImportMap`] and in-memory module cache.
#[derive(Clone)]
pub(crate) struct ImportMapModuleLoader {
    import_map: Rc<RefCell<ImportMap>>,
    sources: Rc<RefCell<HashMap<String, ModuleFetchResponse>>>,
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

    fn clear_in_progress(&self) {
        if let Ok(mut guard) = self.in_progress.try_borrow_mut() {
            guard.clear();
        }
    }
}

impl ModuleLoader for ImportMapModuleLoader {
    fn resolve(&self, specifier: &str, referrer: &str) -> EcmaResult<String> {
        let ref_opt = if referrer.is_empty() {
            self.base_url.as_deref()
        } else {
            Some(referrer)
        };
        self.resolve_specifier(specifier, ref_opt)
            .map_err(|err| EcmaError::TypeError(err.to_string()))
    }

    fn load(&self, resolved: &str, _import_type: Option<&str>) -> EcmaResult<String> {
        self.fetch_module_source(resolved)
            .map_err(|err| EcmaError::TypeError(err.to_string()))
    }
}

/// Parse, load, link, and evaluate an ES module source string with explicit cycle tracking.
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
    if let Some(ldr) = loader {
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        detect_module_cycle(ldr, entry_url, source, &mut visiting, &mut visited)?;
        ldr.mark_in_progress(entry_url);
    }
    let eval_res = vm
        .eval_module(entry_url, source)
        .map(|_| ())
        .map_err(|err| CoreEngineError::Script(err.to_string()));
    let drain_res = drain_all_microtasks_watched(state, vm, watchdog);
    if let Some(ldr) = loader {
        ldr.clear_in_progress();
    }
    eval_res?;
    drain_res?;
    Ok(())
}

fn detect_module_cycle(
    loader: &ImportMapModuleLoader,
    url: &str,
    source: &str,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
) -> Result<(), CoreEngineError> {
    if !visiting.insert(url.to_owned()) {
        return Err(CoreEngineError::Script(format!(
            "cyclic module dependency detected: `{url}`"
        )));
    }
    for specifier in parse_static_module_imports(source) {
        let Ok(resolved) = loader.resolve_specifier(&specifier, Some(url)) else {
            continue;
        };
        if visiting.contains(&resolved) {
            return Err(CoreEngineError::Script(format!(
                "cyclic module dependency detected: `{resolved}`"
            )));
        }
        if visited.contains(&resolved) {
            continue;
        }
        if let Ok(dep_src) = loader.fetch_module_source(&resolved) {
            detect_module_cycle(loader, &resolved, &dep_src, visiting, visited)?;
        }
    }
    visiting.remove(url);
    visited.insert(url.to_owned());
    Ok(())
}

fn parse_static_module_imports(source: &str) -> Vec<String> {
    let mut specs = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let rest = &source[i..];
        let matched = match_keyword_boundary(source, i, "from").or_else(|| {
            match_keyword_boundary(source, i, "import")
                .filter(|&after| bytes[after..].iter().any(|b| !b.is_ascii_whitespace()))
        });
        if let Some(after) = matched {
            let mut j = after;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'\'' || bytes[j] == b'"') {
                let quote = bytes[j];
                j += 1;
                let start = j;
                while j < bytes.len() && bytes[j] != quote && bytes[j] != b'\n' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == quote {
                    if let Some(spec) = source.get(start..j) {
                        specs.push(spec.to_owned());
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        let ch_len = rest.chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    specs
}

fn match_keyword_boundary(source: &str, idx: usize, kw: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    if !source[idx..].starts_with(kw) {
        return None;
    }
    if idx > 0 {
        let prev = bytes[idx - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' {
            return None;
        }
    }
    let after = idx + kw.len();
    if after < bytes.len() {
        let next = bytes[after];
        if next.is_ascii_alphanumeric() || next == b'_' || next == b'$' {
            return None;
        }
    }
    Some(after)
}
