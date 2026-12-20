//! ES Modules (`<script type="module">`) and `<script type="importmap">` support for `boa_engine`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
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

/// Classification of an inline `<script>` element discovered in document order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptKind {
    /// Classic JavaScript `<script>`.
    Classic,
    /// ES module `<script type="module">`.
    Module,
    /// Import map `<script type="importmap">`.
    ImportMap,
}

/// Inline `<script>` source paired with its execution kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptItem {
    pub(crate) kind: ScriptKind,
    pub(crate) source: String,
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
    sources: Rc<RefCell<HashMap<String, String>>>,
    modules: Rc<RefCell<HashMap<String, Module>>>,
    base_url: Option<String>,
}

impl ImportMapModuleLoader {
    /// Create a new loader scoped to an optional document `base_url`.
    pub(crate) fn new(base_url: Option<String>) -> Self {
        Self {
            import_map: Rc::new(RefCell::new(ImportMap::new())),
            sources: Rc::new(RefCell::new(HashMap::new())),
            modules: Rc::new(RefCell::new(HashMap::new())),
            base_url,
        }
    }

    /// Return a shared handle to the underlying [`ImportMap`].
    pub(crate) fn import_map(&self) -> Rc<RefCell<ImportMap>> {
        Rc::clone(&self.import_map)
    }

    /// Register JavaScript module source text under a resolved specifier key.
    #[cfg(test)]
    pub(crate) fn register_source(&self, url: impl Into<String>, source: impl Into<String>) {
        if let Ok(mut guard) = self.sources.try_borrow_mut() {
            guard.insert(url.into(), source.into());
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
            .import_map
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("import map re-entrancy error"))?
            .resolve(&spec_str, ref_url)
            .ok_or_else(|| {
                JsNativeError::typ()
                    .with_message(format!("cannot resolve module specifier `{spec_str}`"))
            })?;

        if let Some(cached) = self
            .modules
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("module cache re-entrancy error"))?
            .get(&resolved)
            .cloned()
        {
            return Ok(cached);
        }

        let source_text = self
            .sources
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("module source re-entrancy error"))?
            .get(&resolved)
            .cloned()
            .ok_or_else(|| {
                JsNativeError::typ().with_message(format!("module not found: `{resolved}`"))
            })?;

        let parsed = {
            let mut ctx = context
                .try_borrow_mut()
                .map_err(|_| JsNativeError::error().with_message("JS context re-entrancy error"))?;
            let src = Source::from_bytes(source_text.as_bytes())
                .with_path(std::path::Path::new(resolved.as_str()));
            Module::parse(src, None, &mut ctx)?
        };
        if let Ok(mut cache) = self.modules.try_borrow_mut() {
            cache.insert(resolved, parsed.clone());
        }
        Ok(parsed)
    }
}

/// Parse, load, link, and evaluate an ES module source string on `context`.
pub(crate) fn evaluate_module_source(
    source: &str,
    path: Option<&str>,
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
    let promise = module.load_link_evaluate(context);
    drain_all_microtasks_watched(state, context, watchdog)?;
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
