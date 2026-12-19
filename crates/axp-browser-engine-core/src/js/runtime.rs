//! Bounded `boa_engine` script execution over [`SlabDom`].

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::{Context, Source};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::observer::drain_mutation_observers;
use crate::js::web_apis::drain_timers;
use crate::js::web_std::{drain_animation_frames, drain_microtasks};

const MAX_TRAVERSAL_NODES: usize = 65_536;

/// Safety limits applied to every embedded JavaScript execution context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsLimits {
    /// Maximum number of loop iterations before aborting script execution.
    pub max_loop_iterations: u64,
    /// Maximum JavaScript call recursion depth.
    pub max_recursion_depth: usize,
    /// Maximum VM value stack size.
    pub max_stack_size: usize,
    /// Maximum number of `console.log` entries recorded per execution.
    pub max_console_logs: usize,
    /// Maximum number of DOM elements created via `document.createElement`.
    pub max_created_elements: usize,
    /// Maximum byte length allowed for strings passed into DOM mutators or `console.log`.
    pub max_string_bytes: usize,
    /// Maximum total event listeners registered across a script context.
    pub max_event_listeners: usize,
    /// Maximum event listeners registered on a single DOM element.
    pub max_event_listeners_per_element: usize,
    /// Maximum nested `dispatchEvent` / `click` re-entrancy depth.
    pub max_event_dispatch_depth: usize,
    /// Maximum history entries recorded via `history.pushState` / `history.replaceState`.
    pub max_history_entries: usize,
    /// Maximum pending timers registered via `setTimeout`.
    pub max_timers: usize,
    /// Maximum timer callbacks drained after script execution.
    pub max_timer_drains: usize,
    /// Maximum `MutationObserver` instances registered per script context.
    pub max_observers: usize,
    /// Maximum pending mutation records buffered per `MutationObserver`.
    pub max_mutation_records: usize,
    /// Maximum `MutationObserver` drain iterations after scripts or timers.
    pub max_observer_drains: usize,
}

impl Default for JsLimits {
    fn default() -> Self {
        Self {
            max_loop_iterations: 100_000,
            max_recursion_depth: 128,
            max_stack_size: 10_000,
            max_console_logs: 256,
            max_created_elements: 4_096,
            max_string_bytes: 65_536,
            max_event_listeners: 1_024,
            max_event_listeners_per_element: 32,
            max_event_dispatch_depth: 16,
            max_history_entries: 64,
            max_timers: 64,
            max_timer_drains: 64,
            max_observers: 32,
            max_mutation_records: 256,
            max_observer_drains: 32,
        }
    }
}

/// Summary returned after evaluating inline document scripts or ad-hoc JavaScript.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsRunOutcome {
    /// Number of script blocks evaluated.
    pub scripts_executed: usize,
    /// Whether any script mutated the DOM tree, attributes, or control state.
    pub dom_mutated: bool,
    /// Messages emitted via `console.log(...)`.
    pub console_logs: Vec<String>,
    /// Target scroll position recorded via `window.scrollTo(x, y)`.
    pub scroll_to: Option<(f32, f32)>,
    /// Most recent URL recorded via `history.pushState` or `history.replaceState`.
    pub last_url: Option<String>,
    /// Ordered history URLs recorded via `history.pushState` / `history.replaceState`.
    pub history_entries: Vec<String>,
    /// Form ids (or `slot:<n>`) submitted via `form.submit()`.
    pub submitted_forms: Vec<String>,
}

/// Execute all inline JavaScript `<script>` elements in document order against `dom`.
///
/// Skips external `<script src="...">` elements and non-JavaScript `type` attributes
/// such as `application/json`.
pub fn execute_document_scripts(
    dom: &mut SlabDom,
    limits: JsLimits,
) -> Result<JsRunOutcome, CoreEngineError> {
    let (outcome, err) = execute_document_scripts_with_partial(dom, None, limits);
    match err {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// Execute inline document scripts and return both any partial outcome and an optional error.
pub(crate) fn execute_document_scripts_with_partial(
    dom: &mut SlabDom,
    base_url: Option<&str>,
    limits: JsLimits,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let scripts = collect_inline_scripts(dom);
    if scripts.is_empty() {
        return (JsRunOutcome::default(), None);
    }
    let refs: Vec<&str> = scripts.iter().map(String::as_str).collect();
    run_scripts_with_partial(dom, &refs, base_url, limits)
}

/// Evaluate a single JavaScript snippet and return both any partial outcome and an optional error.
pub(crate) fn eval_script_on_dom_with_partial(
    dom: &mut SlabDom,
    source: &str,
    base_url: Option<&str>,
    limits: JsLimits,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    run_scripts_with_partial(dom, &[source], base_url, limits)
}

fn run_scripts_with_partial(
    dom: &mut SlabDom,
    scripts: &[&str],
    base_url: Option<&str>,
    limits: JsLimits,
) -> (JsRunOutcome, Option<CoreEngineError>) {
    let owned_dom = std::mem::take(dom);
    let shared = Rc::new(RefCell::new(DomBridgeState::new(
        owned_dom,
        limits,
        base_url.map(str::to_owned),
    )));
    let mut context = Context::default();
    configure_limits(&mut context, limits);

    let mut scripts_executed = 0usize;
    let eval_res = install_dom_globals(&mut context, Rc::clone(&shared)).and_then(|()| {
        for source in scripts {
            context.eval(Source::from_bytes(*source))?;
            scripts_executed = scripts_executed.saturating_add(1);
            drain_microtasks(&mut context)?;
        }
        drain_mutation_observers(&mut context)?;
        drain_animation_frames(&mut context)?;
        drain_timers(&mut context)?;
        drain_microtasks(&mut context)?;
        Ok(())
    });

    // Drop the context before extracting the DOM so no Rc clones remain in host data.
    drop(context);

    let outcome = match shared.try_borrow_mut() {
        Ok(mut guard) => {
            *dom = std::mem::take(&mut guard.dom);
            JsRunOutcome {
                scripts_executed,
                dom_mutated: guard.dom_mutated,
                console_logs: std::mem::take(&mut guard.console_logs),
                scroll_to: guard.scroll_to,
                last_url: guard.last_url.take(),
                history_entries: std::mem::take(&mut guard.history_entries),
                submitted_forms: std::mem::take(&mut guard.submitted_forms),
            }
        }
        Err(_) => {
            return (
                JsRunOutcome {
                    scripts_executed,
                    ..JsRunOutcome::default()
                },
                Some(CoreEngineError::Script(
                    "DOM bridge remained borrowed after script context dropped".to_owned(),
                )),
            );
        }
    };

    let err = eval_res
        .err()
        .map(|js_err| CoreEngineError::Script(js_err.to_string()));
    (outcome, err)
}

fn configure_limits(context: &mut Context, limits: JsLimits) {
    let runtime_limits = context.runtime_limits_mut();
    runtime_limits.set_loop_iteration_limit(limits.max_loop_iterations);
    runtime_limits.set_recursion_limit(limits.max_recursion_depth);
    runtime_limits.set_stack_size_limit(limits.max_stack_size);
}

fn collect_inline_scripts(dom: &SlabDom) -> Vec<String> {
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
            if slot.attr("src").is_none() && is_js_script_type(slot.attr("type")) {
                let text = dom.text_content(idx);
                if !text.trim().is_empty() {
                    scripts.push(text);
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

fn is_js_script_type(raw_type: Option<&str>) -> bool {
    let Some(script_type) = raw_type.map(str::trim) else {
        return true;
    };
    script_type.is_empty()
        || script_type.eq_ignore_ascii_case("text/javascript")
        || script_type.eq_ignore_ascii_case("application/javascript")
        || script_type.eq_ignore_ascii_case("text/ecmascript")
        || script_type.eq_ignore_ascii_case("application/ecmascript")
        || script_type.eq_ignore_ascii_case("module")
}
