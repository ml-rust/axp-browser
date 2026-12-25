//! Ordered `<script>` manifest discovery for spec-ordered execution.

use std::collections::HashSet;

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::js::{ImportMap, parse_dynamic_module_imports, parse_static_module_imports};

use super::bench_subresources::{is_modulepreload_rel, push_inline_data_script};
use super::subresource_ingest::resolve_url_against_base;

/// Maximum total external module scripts queued while expanding an ES module graph.
pub(super) const MAX_MODULE_GRAPH_SCRIPTS: usize = 256;

/// Classification of a `<script>` element for spec-ordered execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PendingScriptEntry {
    /// Inline `<script type="importmap">` JSON payload.
    ImportMap(String),
    /// Inline classic JavaScript `<script>`.
    InlineClassic(String),
    /// External classic `<script src="...">` without `defer`.
    ExternalClassic {
        raw_url: String,
        resolved_url: String,
    },
    /// External classic `<script src="..." defer>`.
    ExternalDefer {
        raw_url: String,
        resolved_url: String,
    },
    /// Inline `<script type="module">`.
    InlineModule(String),
    /// External `<script type="module" src="...">`.
    ExternalModule {
        raw_url: String,
        resolved_url: String,
    },
}

/// Ordered script manifest discovered while parsing a document.
#[derive(Debug, Default)]
pub(super) struct ScriptManifest {
    pub(super) entries: Vec<PendingScriptEntry>,
    pub(super) external_urls: HashSet<String>,
    pub(super) module_urls: HashSet<String>,
    pub(super) import_map: ImportMap,
    pub(super) has_external: bool,
    pub(super) has_module_deps: bool,
}

fn collect_modulepreload_link(manifest: &mut ScriptManifest, slot: &NodeSlot, base_url: &str) {
    if let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty())
        && !href
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        && manifest.module_urls.len() < MAX_MODULE_GRAPH_SCRIPTS
    {
        manifest
            .module_urls
            .insert(resolve_url_against_base(base_url, href));
    }
}

/// Collect all `<script>` elements in document tree order, separating inline,
/// external classic, `defer`, `module`, and `importmap` scripts.
pub(super) fn collect_ordered_scripts(dom: &SlabDom, base_url: &str) -> ScriptManifest {
    let mut manifest = ScriptManifest::default();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 65_536 {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
            && is_modulepreload_rel(slot.attr("rel"))
        {
            collect_modulepreload_link(&mut manifest, slot, base_url);
            continue;
        }
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            let raw_type = slot.attr("type").map(str::trim).unwrap_or("");
            let is_module = raw_type.eq_ignore_ascii_case("module");
            let is_importmap = raw_type.eq_ignore_ascii_case("importmap");
            let is_classic = is_classic_script_type(raw_type);
            let is_defer = slot.attr("defer").is_some();
            if is_classic && slot.attr("nomodule").is_some() {
                continue;
            }

            if let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                if src
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    push_inline_data_script(&mut manifest, base_url, src, is_module, is_classic);
                    continue;
                }
                let resolved_url = resolve_url_against_base(base_url, src);
                if is_module {
                    manifest.has_external = true;
                    manifest.has_module_deps = true;
                    manifest.external_urls.insert(resolved_url.clone());
                    manifest.module_urls.insert(resolved_url.clone());
                    let raw_url = src.to_owned();
                    manifest.entries.push(PendingScriptEntry::ExternalModule {
                        raw_url,
                        resolved_url,
                    });
                } else if is_classic {
                    manifest.has_external = true;
                    manifest.external_urls.insert(resolved_url.clone());
                    let raw_url = src.to_owned();
                    let entry = if is_defer {
                        PendingScriptEntry::ExternalDefer {
                            raw_url,
                            resolved_url,
                        }
                    } else {
                        PendingScriptEntry::ExternalClassic {
                            raw_url,
                            resolved_url,
                        }
                    };
                    manifest.entries.push(entry);
                }
                continue;
            }

            let text = dom.text_content(idx);
            if text.trim().is_empty() {
                continue;
            }
            if is_importmap {
                let _ = manifest
                    .import_map
                    .merge_json_with_base(&text, Some(base_url));
                manifest.entries.push(PendingScriptEntry::ImportMap(text));
            } else if is_module {
                collect_inline_module_deps(&mut manifest, base_url, &text);
                manifest
                    .entries
                    .push(PendingScriptEntry::InlineModule(text));
            } else if is_classic {
                manifest
                    .entries
                    .push(PendingScriptEntry::InlineClassic(text));
            }
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document)
            && !slot
                .tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    manifest
}

pub(super) fn collect_inline_module_deps(
    manifest: &mut ScriptManifest,
    base_url: &str,
    source: &str,
) {
    for spec in parse_static_module_imports(source) {
        if manifest.module_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            return;
        }
        if let Some(resolved) = manifest.import_map.resolve(&spec, Some(base_url)) {
            manifest.external_urls.insert(resolved.clone());
            manifest.module_urls.insert(resolved);
            manifest.has_external = true;
            manifest.has_module_deps = true;
        }
    }
    for spec in parse_dynamic_module_imports(source) {
        if manifest.module_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            return;
        }
        if let Some(resolved) = manifest.import_map.resolve(&spec, Some(base_url)) {
            manifest.module_urls.insert(resolved);
        }
    }
}

fn is_classic_script_type(raw_type: &str) -> bool {
    raw_type.is_empty()
        || raw_type.eq_ignore_ascii_case("text/javascript")
        || raw_type.eq_ignore_ascii_case("application/javascript")
        || raw_type.eq_ignore_ascii_case("text/ecmascript")
        || raw_type.eq_ignore_ascii_case("application/ecmascript")
}

/// Find an unexecuted DOM `(slot, generation)` matching an external `<script src="...">` element.
pub(super) fn find_external_script_slot(
    dom: &SlabDom,
    base_url: &str,
    raw_url: &str,
    resolved_url: &str,
    completed: &HashSet<(u32, u32)>,
) -> Option<(u32, u32)> {
    dom.iter_slots().find_map(|slot| {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            return None;
        }
        let pair = (slot.slot_index, slot.generation);
        if completed.contains(&pair) {
            return None;
        }
        let src = slot.attr("src")?.trim();
        if src == raw_url || resolve_url_against_base(base_url, src) == resolved_url {
            Some(pair)
        } else {
            None
        }
    })
}

/// Find an unexecuted DOM `(slot, generation)` matching an inline classic `<script>` element's text.
pub(super) fn find_inline_classic_script_slot(
    dom: &SlabDom,
    source: &str,
    completed: &HashSet<(u32, u32)>,
) -> Option<(u32, u32)> {
    dom.iter_slots().find_map(|slot| {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
            || slot.attr("src").is_some()
        {
            return None;
        }
        let pair = (slot.slot_index, slot.generation);
        if completed.contains(&pair) {
            return None;
        }
        let ty = slot.attr("type").map(str::trim).unwrap_or("");
        if ty.eq_ignore_ascii_case("module") || ty.eq_ignore_ascii_case("importmap") {
            return None;
        }
        if dom.text_content(slot.slot_index) == source {
            Some(pair)
        } else {
            None
        }
    })
}

/// Collect parser-blocking classic external `<script src="...">` elements inserted by `document.write`.
pub(super) fn collect_written_external_scripts(
    dom: &SlabDom,
    base_url: &str,
    written_slots: &[(u32, u32)],
    completed: &HashSet<(u32, u32)>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for &(slot_index, generation) in written_slots {
        if completed.contains(&(slot_index, generation)) {
            continue;
        }
        let Some(slot) = dom.get_checked(slot_index, generation) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            continue;
        }
        if slot.attr("async").is_some() || slot.attr("defer").is_some() {
            continue;
        }
        let raw_type = slot.attr("type").map(str::trim).unwrap_or("");
        if !is_classic_script_type(raw_type) {
            continue;
        }
        let Some(raw) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if raw
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        let resolved = resolve_url_against_base(base_url, raw);
        out.push((raw.to_owned(), resolved));
    }
    out
}

/// Classic script execution item: `(source, optional (slot, gen), is_defer)`.
pub(super) type ClassicScriptRun = (String, Option<(u32, u32)>, bool);

/// Rebuild remaining unexecuted script entries after `document.write` inserted new scripts.
pub(super) fn build_paused_script_entries(
    dom: &SlabDom,
    base_url: &str,
    mut paused_entries: Vec<PendingScriptEntry>,
    remaining_classic: &[ClassicScriptRun],
    module_phase: &[(String, String)],
    completed: &HashSet<(u32, u32)>,
) -> Vec<PendingScriptEntry> {
    for (rem_src, rem_slot, is_defer) in remaining_classic {
        if let Some(pair) = *rem_slot
            && completed.contains(&pair)
        {
            continue;
        }
        if let Some((s, g)) = *rem_slot
            && let Some(node) = dom.get_checked(s, g)
            && let Some(raw) = node.attr("src").map(str::trim).filter(|u| !u.is_empty())
        {
            let resolved = resolve_url_against_base(base_url, raw);
            let entry = if *is_defer {
                PendingScriptEntry::ExternalDefer {
                    raw_url: raw.to_owned(),
                    resolved_url: resolved,
                }
            } else {
                PendingScriptEntry::ExternalClassic {
                    raw_url: raw.to_owned(),
                    resolved_url: resolved,
                }
            };
            paused_entries.push(entry);
        } else {
            paused_entries.push(PendingScriptEntry::InlineClassic(rem_src.clone()));
        }
    }
    for (mod_url, mod_src) in module_phase {
        if mod_url == base_url {
            paused_entries.push(PendingScriptEntry::InlineModule(mod_src.clone()));
        } else {
            paused_entries.push(PendingScriptEntry::ExternalModule {
                raw_url: mod_url.clone(),
                resolved_url: mod_url.clone(),
            });
        }
    }
    paused_entries
}
