//! Shared JS runtime types, cooperative watchdog, `rAF` mode, and farbling seed.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axp_browser_ipc::{WireDialogEvent, WireIdbOp, WireRealtimeCommand};
use ecmar::Vm;

use crate::engine::CrossAgentMessage;
use crate::error::CoreEngineError;
use crate::js::dom_bridge::JsPendingFetch;
use crate::js::ecmar_rt::configure_vm_limits;

/// Default interactive cooperative slice budget in milliseconds.
pub const DEFAULT_SLICE_INTERACTIVE_MS: u64 = 16;
/// Default background cooperative slice budget in milliseconds.
pub const DEFAULT_SLICE_BACKGROUND_MS: u64 = 50;
/// Default hard wall-clock ceiling per JS turn in milliseconds.
pub const DEFAULT_HARD_TURN_CEILING_MS: u64 = 5_000;

const WATCHDOG_ERROR_MESSAGE: &str = "RangeError: script watchdog timeout";
const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Mutable `(localStorage, sessionStorage)` map pair passed into JS execution.
pub type StoragePair<'a> = (
    &'a mut HashMap<String, String>,
    &'a mut HashMap<String, String>,
);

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
    /// Cooperative slice budget for interactive turns in milliseconds.
    pub slice_interactive_ms: u64,
    /// Cooperative slice budget for background turns in milliseconds.
    pub slice_background_ms: u64,
    /// Hard wall-clock turn ceiling in milliseconds before aborting with a watchdog error.
    pub hard_turn_ceiling_ms: u64,
    /// Scheduling mode for draining `requestAnimationFrame` callbacks.
    pub raf_mode: RafMode,
    /// Whether JIT compilation (and `WebAssembly` compilation/instantiation) is enabled.
    pub allow_jit: bool,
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
            slice_interactive_ms: DEFAULT_SLICE_INTERACTIVE_MS,
            slice_background_ms: DEFAULT_SLICE_BACKGROUND_MS,
            hard_turn_ceiling_ms: DEFAULT_HARD_TURN_CEILING_MS,
            raf_mode: RafMode::Efficient,
            allow_jit: true,
        }
    }
}

impl JsLimits {
    /// Return benchmark-oriented limits with expanded iteration, DOM, timer, and timing budgets.
    #[must_use]
    pub fn benchmark() -> Self {
        Self {
            max_loop_iterations: 10_000_000_000,
            max_recursion_depth: 1_024,
            max_stack_size: 100_000,
            max_created_elements: 250_000,
            max_string_bytes: 16 * 1024 * 1024,
            max_event_listeners: 32_768,
            max_event_listeners_per_element: 512,
            max_event_dispatch_depth: 64,
            max_history_entries: 1_024,
            max_timers: 4_096,
            max_timer_drains: 4_096,
            max_observers: 1_024,
            max_mutation_records: 8_192,
            max_observer_drains: 512,
            hard_turn_ceiling_ms: 300_000,
            raf_mode: RafMode::Faithful,
            ..Self::default()
        }
    }
}

/// Pre-fetched HTTP response exposed to in-page `fetch(url)` calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFetchResponse {
    /// HTTP status code (e.g. `200`, `404`).
    pub status: u16,
    /// Final resolved URL for the response.
    pub url: String,
    /// Response headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// Exact raw response body bytes shared across cache clones without UTF-8 loss.
    pub body_bytes: Arc<Vec<u8>>,
    /// Whether the underlying request timed out before completing.
    pub timed_out: bool,
}

impl JsFetchResponse {
    /// Decode `body_bytes` as lossy UTF-8 text without retaining a duplicate string buffer.
    #[must_use]
    pub fn body_text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.body_bytes)
    }

    /// Replace `body_bytes` with an empty shared buffer (e.g. for `HEAD` responses).
    pub fn clear_body(&mut self) {
        self.body_bytes = Arc::new(Vec::new());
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
    /// Most recent same-document URL update via `history.pushState`, `replaceState`, `back`/`forward`, or hash change.
    pub last_url: Option<String>,
    /// Navigation URL requested by script via `location.href`, `assign()`, `replace()`, or `location.search`.
    pub pending_navigation_url: Option<String>,
    /// `true` when `pending_navigation_url` came from `location.replace(...)` (adds no history entry).
    pub pending_navigation_replace: bool,
    /// Ordered history URLs recorded via `history.pushState` / `history.replaceState`.
    pub history_entries: Vec<String>,
    /// Form ids (or `slot:<n>`) submitted via `form.submit()`.
    pub submitted_forms: Vec<String>,
    /// Requests emitted via `fetch(...)` or `XMLHttpRequest` awaiting host fulfillment.
    pub pending_fetches: Vec<JsPendingFetch>,
    /// Unique `request_id`s settled during this turn whose cached responses should be dropped.
    pub settled_fetch_ids: Vec<u64>,
    /// Unique `request_id`s aborted during this turn whose host network tasks must be cancelled.
    pub cancelled_fetch_ids: Vec<u64>,
    /// Resolved ES module URLs requested at runtime (e.g. dynamic `import()`) absent from cache.
    pub missing_module_urls: Vec<String>,
    /// Whether a dispatched DOM event called `preventDefault()`.
    pub default_prevented: bool,
    /// Snapshot of allocated `<canvas>` 2D RGBA8 pixel buffers keyed by DOM slot index.
    pub canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    /// Recorded untrusted-web JS dialogs triggered during script or event execution.
    pub dialogs: Vec<WireDialogEvent>,
    /// Pending `document.cookie` writes `(document_url, raw_assignment)` recorded during this turn.
    pub cookie_writes: Vec<(String, String)>,
    /// Outbound cross-agent messages emitted by remote `WindowProxy` calls during this turn.
    pub(crate) outbound_agent_messages: Vec<CrossAgentMessage>,
    /// Child `frame_id`s removed from the frame tree during this turn.
    pub(crate) removed_frame_ids: Vec<u64>,
    /// Outbound IndexedDB persistence ops emitted during this turn.
    pub(crate) idb_ops: Vec<WireIdbOp>,
    /// Outbound WebSocket/realtime commands emitted during this turn.
    pub(crate) realtime_commands: Vec<WireRealtimeCommand>,
    /// Parser-blocking classic `<script src="...">` slots inserted by `document.write` this turn.
    pub(crate) written_script_slots: Vec<(u32, u32)>,
}

/// Scheduling mode for draining `requestAnimationFrame` callbacks.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum RafMode {
    /// Drain queued and chained frame callbacks within bounded limits.
    Faithful,
    /// Drain at most one virtual animation tick per turn (headless default).
    #[default]
    Efficient,
    /// Skip draining animation frame callbacks completely.
    Suspended,
}

/// Cooperative turn watchdog enforcing the hard wall-clock ceiling from [`JsLimits`].
#[derive(Debug, Clone, Copy)]
pub struct WatchdogTimer {
    started_at: Instant,
    hard_ceiling_ms: u64,
    slice_interactive_ms: u64,
    slice_background_ms: u64,
}

impl WatchdogTimer {
    /// Start a new watchdog timer using slice and ceiling budgets from `limits`.
    #[must_use]
    pub fn new(limits: JsLimits) -> Self {
        Self {
            started_at: Instant::now(),
            hard_ceiling_ms: limits.hard_turn_ceiling_ms,
            slice_interactive_ms: limits.slice_interactive_ms,
            slice_background_ms: limits.slice_background_ms,
        }
    }

    /// Return elapsed wall-clock time since this watchdog started.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Return the configured interactive cooperative slice budget.
    #[must_use]
    pub fn slice_interactive(&self) -> Duration {
        Duration::from_millis(self.slice_interactive_ms)
    }

    /// Return the configured background cooperative slice budget.
    #[must_use]
    pub fn slice_background(&self) -> Duration {
        Duration::from_millis(self.slice_background_ms)
    }

    /// Check whether the hard turn ceiling has been exceeded.
    pub fn check(&self) -> Result<(), CoreEngineError> {
        if self.hard_ceiling_ms == 0
            || self.started_at.elapsed() >= Duration::from_millis(self.hard_ceiling_ms)
        {
            return Err(CoreEngineError::Script(WATCHDOG_ERROR_MESSAGE.to_owned()));
        }
        Ok(())
    }
}

/// Shared deadline polled by `ecmar`'s VM watchdog callback across persistent realm turns.
#[derive(Debug, Clone)]
pub struct WatchdogDeadline {
    origin: Instant,
    deadline_ns: Arc<AtomicU64>,
}

impl Default for WatchdogDeadline {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchdogDeadline {
    /// Create a disarmed deadline that never expires until [`Self::arm`] is called.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            deadline_ns: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }

    /// Arm the deadline for `limits.hard_turn_ceiling_ms` from now.
    pub fn arm(&self, limits: JsLimits) {
        let ns = if limits.hard_turn_ceiling_ms == 0 {
            0
        } else {
            let target = self
                .origin
                .elapsed()
                .saturating_add(Duration::from_millis(limits.hard_turn_ceiling_ms))
                .as_nanos();
            target.min(u128::from(u64::MAX - 1)) as u64
        };
        self.deadline_ns.store(ns, Ordering::Relaxed);
    }

    /// Disarm the deadline so idle or unguarded reads do not time out.
    pub fn disarm(&self) {
        self.deadline_ns.store(u64::MAX, Ordering::Relaxed);
    }

    /// Arm the deadline and return a guard that disarms it on drop.
    #[must_use]
    pub fn arm_guard(&self, limits: JsLimits) -> WatchdogGuard<'_> {
        self.arm(limits);
        WatchdogGuard(self)
    }

    /// Return `true` when armed and the configured wall-clock deadline has elapsed.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        let deadline = self.deadline_ns.load(Ordering::Relaxed);
        if deadline == u64::MAX {
            return false;
        }
        self.origin.elapsed().as_nanos() >= u128::from(deadline)
    }
}

/// RAII guard that disarms a [`WatchdogDeadline`] when a JS turn exits.
pub struct WatchdogGuard<'a>(&'a WatchdogDeadline);

impl Drop for WatchdogGuard<'_> {
    fn drop(&mut self) {
        self.0.disarm();
    }
}

/// Deterministic per-`(profile_id, eTLD+1)` seed for canvas, audio, and font farbling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FarblingSeed(u64);

impl FarblingSeed {
    /// Derive a stable farbling seed from `profile_id` and ASCII-lowercased `etld_plus_one`.
    ///
    /// Uses length-prefixed 64-bit FNV-1a finalized with SplitMix64 (zero `RandomState`).
    #[must_use]
    pub fn derive(profile_id: &str, etld_plus_one: &str) -> Self {
        let mut hash = FNV1A_OFFSET_BASIS;
        fnv1a_update(&mut hash, &(profile_id.len() as u64).to_le_bytes());
        fnv1a_update(&mut hash, profile_id.as_bytes());
        fnv1a_update(&mut hash, &(etld_plus_one.len() as u64).to_le_bytes());
        for byte in etld_plus_one.bytes() {
            hash ^= u64::from(byte.to_ascii_lowercase());
            hash = hash.wrapping_mul(FNV1A_PRIME);
        }
        Self(splitmix64(hash))
    }

    /// Return the raw 64-bit seed value.
    #[must_use]
    pub fn as_u64(self) -> u64 {
        self.0
    }

    /// Return a deterministic floating-point sample in `[0.0, 1.0)`.
    #[must_use]
    pub fn unit_f64(self, domain_tag: u64, index: u64) -> f64 {
        let mixed = splitmix64(self.0 ^ splitmix64(domain_tag) ^ splitmix64(index));
        let top53 = mixed >> 11;
        (top53 as f64) / ((1u64 << 53) as f64)
    }
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(FNV1A_PRIME);
    }
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// Apply loop and recursion limits to an `ecmar::Vm`.
pub(crate) fn configure_realm_limits(vm: &mut Vm, limits: JsLimits) {
    configure_vm_limits(vm, limits);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_zero_ceiling_times_out_immediately() {
        let limits = JsLimits {
            hard_turn_ceiling_ms: 0,
            ..JsLimits::default()
        };
        let timer = WatchdogTimer::new(limits);
        assert!(matches!(
            timer.check(),
            Err(CoreEngineError::Script(ref msg)) if msg == "RangeError: script watchdog timeout"
        ));
    }

    #[test]
    fn farbling_seed_is_deterministic_distinct_and_case_insensitive() {
        let a = FarblingSeed::derive("profile-a", "Example.COM");
        let b = FarblingSeed::derive("profile-a", "example.com");
        let other_site = FarblingSeed::derive("profile-a", "other.com");
        let other_profile = FarblingSeed::derive("profile-b", "example.com");

        assert_eq!(a, b);
        assert_eq!(a.as_u64(), b.as_u64());
        assert_ne!(a, other_site);
        assert_ne!(a, other_profile);

        let sample = a.unit_f64(1, 42);
        assert!((0.0..1.0).contains(&sample));
        assert_eq!(sample.to_bits(), b.unit_f64(1, 42).to_bits());
    }
}
