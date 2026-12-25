//! Process-wide cooperative stop-signal timer for `ecmar` VM turns.
//!
//! Spawns at most one background thread per process to signal [`StopHandle::request_stop`]
//! when a turn's wall-clock ceiling expires.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ecmar::{StopHandle, Vm};

use crate::error::CoreEngineError;
use crate::js::backend::{JsLimits, WATCHDOG_ERROR_MESSAGE};

/// Global singleton timer scheduler shared by every JS turn in the process.
struct StopTimer {
    inner: Mutex<TimerState>,
    wake: Condvar,
}

struct TimerState {
    next_token: u64,
    thread_started: bool,
    entries: BTreeMap<(Instant, u64), (u64, StopHandle)>,
}

impl StopTimer {
    fn global() -> &'static Self {
        static TIMER: OnceLock<StopTimer> = OnceLock::new();
        TIMER.get_or_init(|| Self {
            inner: Mutex::new(TimerState {
                next_token: 1,
                thread_started: false,
                entries: BTreeMap::new(),
            }),
            wake: Condvar::new(),
        })
    }

    fn ensure_thread_started(&'static self, state: &mut TimerState) {
        if state.thread_started {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("axp-js-stop-timer".to_owned())
            .spawn(move || self.run_loop());
        if spawned.is_ok() {
            state.thread_started = true;
        }
    }

    fn schedule(&'static self, deadline: Instant, turn: u64, handle: StopHandle) -> u64 {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        self.ensure_thread_started(&mut guard);
        let token = guard.next_token;
        guard.next_token = guard.next_token.wrapping_add(1).max(1);
        let old_first = guard.entries.keys().next().map(|&(d, _)| d);
        guard.entries.insert((deadline, token), (turn, handle));
        if old_first.is_none_or(|first| deadline < first) {
            self.wake.notify_one();
        }
        token
    }

    fn cancel(&self, deadline: Instant, token: u64) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.entries.remove(&(deadline, token));
    }

    fn run_loop(&self) {
        loop {
            let mut expired = Vec::new();
            {
                let mut guard = match self.inner.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let now = Instant::now();
                while let Some((&(deadline, _), _)) = guard.entries.first_key_value() {
                    if deadline > now {
                        break;
                    }
                    if let Some((_, entry)) = guard.entries.pop_first() {
                        expired.push(entry);
                    }
                }
                if expired.is_empty() {
                    let next_wait = guard
                        .entries
                        .first_key_value()
                        .map(|(&(deadline, _), _)| deadline.saturating_duration_since(now));
                    match next_wait {
                        None => drop(self.wake.wait(guard)),
                        Some(duration) => drop(self.wake.wait_timeout(guard, duration)),
                    }
                    continue;
                }
            }
            for (turn, handle) in expired {
                let _ = handle.request_stop(turn);
            }
        }
    }
}

/// Active timer registration for one `ecmar` turn.
///
/// Cancels its scheduled deadline when dropped or passed to [`Self::finish`].
pub(crate) struct TurnTimer {
    pending: Option<(Instant, u64)>,
}

impl TurnTimer {
    /// Cancel the pending timer registration and end the current VM turn.
    pub(crate) fn finish(mut self, vm: &mut Vm) {
        self.cancel();
        vm.end_turn();
    }

    fn cancel(&mut self) {
        if let Some((deadline, token)) = self.pending.take() {
            StopTimer::global().cancel(deadline, token);
        }
    }
}

impl Drop for TurnTimer {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Begin a new VM turn and arm the process-wide stop timer for `limits.hard_turn_ceiling_ms`.
#[must_use]
pub(crate) fn arm_turn_stop(vm: &mut Vm, limits: JsLimits) -> TurnTimer {
    let turn = vm.begin_turn();
    let handle = vm.stop_handle();
    if limits.hard_turn_ceiling_ms == 0 {
        let _ = handle.request_stop(turn);
        return TurnTimer { pending: None };
    }
    let deadline = Instant::now() + Duration::from_millis(limits.hard_turn_ceiling_ms);
    let token = StopTimer::global().schedule(deadline, turn, handle);
    TurnTimer {
        pending: Some((deadline, token)),
    }
}

/// Run `f` inside one stop-signal-guarded VM turn, always calling `end_turn` before returning.
pub(crate) fn with_turn_stop<T>(vm: &mut Vm, limits: JsLimits, f: impl FnOnce(&mut Vm) -> T) -> T {
    let timer = arm_turn_stop(vm, limits);
    let output = f(vm);
    timer.finish(vm);
    output
}

/// Return `true` when `err` represents an `ecmar` turn timeout stop signal.
#[must_use]
pub(crate) fn is_timeout_error(err: &CoreEngineError) -> bool {
    matches!(err, CoreEngineError::Script(msg) if msg == WATCHDOG_ERROR_MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::SlabDom;
    use crate::js::dom_bridge::FetchCacheMap;
    use crate::js::ecmar_rt::make_vm_config;
    use crate::js::realm::FrameJsRealm;
    use ecmar::{EcmaError, Realm};

    #[test]
    fn compiled_endless_loop_stops_and_next_turn_works() {
        let limits = JsLimits {
            hard_turn_ceiling_ms: 150,
            ..JsLimits::benchmark()
        };
        let mut realm = Realm::with_config(make_vm_config(limits)).expect("create realm");
        realm
            .eval(
                "function spin(n) { let i = 0; while (n) { i = (i + 1) | 0; } return i; } \
                 for (let k = 0; k < 5000; k++) { spin(0); } \
                 globalThis.afterTimeoutRan = false;",
            )
            .expect("warmup compiled function");
        let cb = realm
            .eval("(() => { globalThis.afterTimeoutRan = true; })")
            .expect("microtask callback");
        realm.enqueue_microtask(cb);

        let start = Instant::now();
        let err = with_turn_stop(realm.vm_mut(), limits, |vm| vm.eval_source("spin(1)"))
            .expect_err("compiled endless loop must time out");
        let elapsed = start.elapsed();

        assert_eq!(err, EcmaError::Timeout);
        assert!(
            elapsed < Duration::from_secs(2),
            "stop took too long: {elapsed:?}"
        );

        let ran = with_turn_stop(realm.vm_mut(), limits, |vm| {
            vm.eval_source("globalThis.afterTimeoutRan")
        })
        .expect("read flag in next turn");
        assert_eq!(
            ran.as_bool(),
            Some(false),
            "microtask must not run in timed-out turn"
        );

        let next = with_turn_stop(realm.vm_mut(), limits, |vm| vm.eval_source("1 + 41"))
            .expect("next turn must succeed after timeout");
        assert_eq!(realm.format_value(next), "42");
    }

    #[test]
    fn frame_realm_compiled_loop_times_out_and_recovers_on_next_turn() {
        let limits = JsLimits {
            hard_turn_ceiling_ms: 150,
            ..JsLimits::benchmark()
        };
        let mut dom = SlabDom::new();
        let fetch_cache = FetchCacheMap::default();
        let mut frame_realm = FrameJsRealm::new(1);

        let (_, warmup_res) = frame_realm.eval_script_with_value(
            &mut dom,
            "function spin(n) { let i = 0; while (n) { i = (i + 1) | 0; } return i; } \
             for (let k = 0; k < 5000; k++) { spin(0); } \
             globalThis.ranAfterLoop = false; \
             queueMicrotask(() => { globalThis.ranAfterLoop = true; }); \
             'warm'",
            limits,
            None,
            None,
            &fetch_cache,
        );
        assert_eq!(warmup_res.expect("warmup turn"), "warm");

        let start = Instant::now();
        let (_, timeout_res) = frame_realm.eval_script_with_value(
            &mut dom,
            "queueMicrotask(() => { globalThis.ranDuringTimeout = true; }); spin(1);",
            limits,
            None,
            None,
            &fetch_cache,
        );
        let elapsed = start.elapsed();
        let err = timeout_res.expect_err("compiled endless loop must time out");
        assert!(is_timeout_error(&err), "unexpected error: {err:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "stop took too long: {elapsed:?}"
        );

        let (_, check_res) = frame_realm.eval_script_with_value(
            &mut dom,
            "String(globalThis.ranDuringTimeout === true) + ':' + String(20 + 22)",
            limits,
            None,
            None,
            &fetch_cache,
        );
        assert_eq!(check_res.expect("recovery turn"), "false:42");
    }
}
