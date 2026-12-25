//! Turn execution and queue draining helpers extracted from [`super::realm`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::Vm;

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{RafMode, StoragePair, WatchdogTimer};
use crate::js::dom_bridge::DomBridgeState;
use crate::js::observer::drain_mutation_observers;
use crate::js::runtime::drain_all_microtasks_watched;
use crate::js::web_apis::drain_timers;
use crate::js::web_std::drain_animation_frames_with_mode;

pub(super) fn take_storage_pair(
    storage: &mut Option<StoragePair<'_>>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    match storage.as_mut() {
        Some((local, session)) => (std::mem::take(*local), std::mem::take(*session)),
        None => (HashMap::new(), HashMap::new()),
    }
}

pub(super) fn restore_from_bridge(
    shared: &Rc<RefCell<DomBridgeState>>,
    dom: &mut SlabDom,
    storage: &mut Option<StoragePair<'_>>,
) {
    if let Ok(mut guard) = shared.try_borrow_mut() {
        *dom = std::mem::take(&mut guard.dom);
        guard.active_doc = None;
        if let Some((local, session)) = storage.as_mut() {
            let (l, s) = guard.sync_top_storage_out();
            **local = l;
            **session = s;
        }
    }
}

pub(super) fn drain_queues(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    raf_mode: RafMode,
    max_timer_delay_ms: Option<u64>,
    watchdog: &WatchdogTimer,
) -> Result<(), CoreEngineError> {
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_animation_frames_with_mode(vm, raf_mode, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_timers(vm, max_timer_delay_ms, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    Ok(())
}

pub(super) fn run_turn_with_watchdog(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    script: &str,
    raf_mode: RafMode,
    watchdog: &WatchdogTimer,
) -> Result<String, CoreEngineError> {
    watchdog.check()?;
    let value = vm
        .eval_source(script.strip_prefix('\u{FEFF}').unwrap_or(script))
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let rendered = vm.format_value(value);
    drain_queues(state, vm, raf_mode, None, watchdog)?;
    Ok(rendered)
}

pub(super) fn run_turn_no_timers(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    script: &str,
    watchdog: &WatchdogTimer,
) -> Result<String, CoreEngineError> {
    watchdog.check()?;
    let value = vm
        .eval_source(script.strip_prefix('\u{FEFF}').unwrap_or(script))
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let rendered = vm.format_value(value);
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    Ok(rendered)
}
