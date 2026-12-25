//! Deadline-driven, non-blocking live-tab event-loop scheduler shared by
//! desktop sessions and headless/agent `serve` sessions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};
use tokio::sync::{mpsc, watch};

use axp_browser_net::IpFilterPolicy;

use crate::adapter::{EngineAdapter, FrameTickResult};
use crate::commands::{ActorContext, ExecOptions, NavCommandResult};
use crate::realtime_bridge::TabWsRegistry;
use crate::server::BrowserServerState;

const MAX_SCRIPT_REDIRECTS: usize = 20;
const FAILED_TICK_RETRY_MS: u64 = 1_000;
const MAX_CONSECUTIVE_TICK_FAILURES: u32 = 5;
/// Minimum foreground interval for `requestAnimationFrame` waves (~60 Hz).
pub const FOREGROUND_RAF_INTERVAL_MS: u64 = 16;
/// Minimum interval for background tab event-loop turns (1 Hz).
pub const BACKGROUND_TAB_INTERVAL_MS: u64 = 1_000;

/// History navigation kind dispatched asynchronously by [`LiveTabScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryNavKind {
    /// Navigate back one history entry.
    Back,
    /// Navigate forward one history entry.
    Forward,
    /// Reload the active document.
    Reload,
}

/// Visual/state change emitted by [`LiveTabScheduler`] when a tab's page changed.
#[derive(Debug, Clone)]
pub struct TabFrameUpdate {
    /// Tab whose document changed or navigated.
    pub tab_id: u64,
    /// Root frame identifier to capture.
    pub frame_id: u64,
    /// Current committed URL of the tab.
    pub url: String,
    /// Renderer DOM/layout mutation sequence after the turn.
    pub mutation_seq: u64,
    /// `true` when this update resulted from a committed navigation.
    pub navigated: bool,
}

/// Asynchronous result delivered from a background network or navigation task.
#[derive(Debug)]
pub enum LiveBgEvent {
    /// One subresource/fetch item or ordered batch finished for `(tab_id, frame_id, document_epoch)`.
    SubresourcesReady {
        /// Owning tab identifier.
        tab_id: u64,
        /// Frame identifier the request belonged to.
        frame_id: u64,
        /// Document epoch the request belonged to.
        document_epoch: u64,
    },
    /// Background navigation finished for `(tab_id, req_id)`.
    NavigationReady {
        /// Owning tab identifier.
        tab_id: u64,
        /// Monotonic request id used to drop superseded navigations.
        req_id: u64,
        /// Committed navigation command result, or `None` if rejected/stale.
        nav: Option<NavCommandResult>,
    },
}

struct TabClockEntry {
    frame_id: u64,
    document_epoch: u64,
    last_turn_started: Instant,
    sub_ms_remainder_ns: u32,
    last_raf_at: Option<Instant>,
    had_pending_raf: bool,
    next_due_at: Option<Instant>,
    last_mutation_seq: u64,
    needs_initial_probe: bool,
    consecutive_tick_failures: u32,
}

impl TabClockEntry {
    fn new_document(frame_id: u64, document_epoch: u64, now: Instant) -> Self {
        Self {
            frame_id,
            document_epoch,
            last_turn_started: now,
            sub_ms_remainder_ns: 0,
            last_raf_at: None,
            had_pending_raf: false,
            next_due_at: Some(now),
            last_mutation_seq: 0,
            needs_initial_probe: true,
            consecutive_tick_failures: 0,
        }
    }

    fn reset_for_new_document(&mut self, frame_id: u64, document_epoch: u64, now: Instant) {
        *self = Self::new_document(frame_id, document_epoch, now);
    }

    fn take_elapsed_ms(&mut self, turn_started: Instant) -> u64 {
        if self.needs_initial_probe {
            self.needs_initial_probe = false;
            self.last_turn_started = turn_started;
            self.sub_ms_remainder_ns = 0;
            return 0;
        }
        let elapsed_ns = turn_started
            .saturating_duration_since(self.last_turn_started)
            .as_nanos()
            .saturating_add(u128::from(self.sub_ms_remainder_ns));
        let advance_ms = u64::try_from(elapsed_ns / 1_000_000).unwrap_or(u64::MAX);
        self.sub_ms_remainder_ns = (elapsed_ns % 1_000_000) as u32;
        self.last_turn_started = turn_started;
        advance_ms
    }
}

type InFlightFetchMap = Arc<std::sync::Mutex<HashMap<u64, HashMap<u64, tokio::task::AbortHandle>>>>;

/// Shared, headless live-page scheduler driving timers, animation frames, and subresources.
pub struct LiveTabScheduler<A: EngineAdapter + 'static> {
    state: Arc<BrowserServerState<A>>,
    window_id: Option<u64>,
    active_tab_id: Option<u64>,
    tabs: HashMap<u64, TabClockEntry>,
    in_flight_navs: HashMap<u64, (u64, watch::Sender<bool>)>,
    next_nav_req_id: u64,
    tab_fetch_limits: HashMap<u64, crate::socket_adapter::TabFetchLimiter>,
    in_flight_fetches: InFlightFetchMap,
    next_synth_fetch_key: u64,
    ws_registry: TabWsRegistry,
    bg_tx: mpsc::UnboundedSender<LiveBgEvent>,
    bg_rx: mpsc::UnboundedReceiver<LiveBgEvent>,
}

impl<A: EngineAdapter + 'static> LiveTabScheduler<A> {
    /// Create a new live-tab scheduler bound to `state`.
    #[must_use]
    pub fn new(state: Arc<BrowserServerState<A>>, window_id: Option<u64>) -> Self {
        let active_tab_id = window_id.and_then(|wid| state.active_tab_id(wid));
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        Self {
            state,
            window_id,
            active_tab_id,
            tabs: HashMap::new(),
            in_flight_navs: HashMap::new(),
            next_nav_req_id: 0,
            tab_fetch_limits: HashMap::new(),
            in_flight_fetches: Arc::new(std::sync::Mutex::new(HashMap::new())),
            next_synth_fetch_key: 1u64 << 63,
            ws_registry: TabWsRegistry::new(IpFilterPolicy::PublicOnly),
            bg_tx,
            bg_rx,
        }
    }

    /// Synchronize tracked tabs with `state`, adding new tabs, pruning closed ones, and waking foreground tabs.
    pub async fn sync_tabs(&mut self) {
        let open = self.state.commands().list_tabs(None).await;
        let now = Instant::now();
        let mut live_ids = HashSet::with_capacity(open.len());
        for tab in open {
            live_ids.insert(tab.tab_id);
            match self.tabs.get_mut(&tab.tab_id) {
                Some(entry)
                    if entry.frame_id == tab.frame_id
                        && entry.document_epoch == tab.document_epoch => {}
                Some(entry) => {
                    let old_fid = entry.frame_id;
                    entry.reset_for_new_document(tab.frame_id, tab.document_epoch, now);
                    self.abort_tab_fetches(tab.tab_id);
                    self.ws_registry.abort_tab(tab.tab_id).await;
                    self.state.adapter().cancel_all_fetches(old_fid).await;
                }
                None => {
                    self.tabs.insert(
                        tab.tab_id,
                        TabClockEntry::new_document(tab.frame_id, tab.document_epoch, now),
                    );
                }
            }
        }
        let closed: Vec<(u64, u64)> = self
            .tabs
            .iter()
            .filter_map(|(&id, e)| (!live_ids.contains(&id)).then_some((id, e.frame_id)))
            .collect();
        for (id, fid) in closed {
            self.tabs.remove(&id);
            self.cancel_tab_navigation(id);
            self.abort_tab_fetches(id);
            self.ws_registry.abort_tab(id).await;
            self.state.adapter().cancel_all_fetches(fid).await;
        }
        self.refresh_active_tab(now);
    }

    fn refresh_active_tab(&mut self, now: Instant) {
        let Some(wid) = self.window_id else {
            return;
        };
        let current_active = self.state.active_tab_id(wid);
        if current_active != self.active_tab_id {
            self.active_tab_id = current_active;
            if let Some(tid) = current_active
                && let Some(entry) = self.tabs.get_mut(&tid)
            {
                entry.consecutive_tick_failures = 0;
                if entry.next_due_at.is_some() || entry.had_pending_raf {
                    entry.next_due_at = Some(now);
                }
            }
        }
    }

    /// Record the latest `mutation_seq` already rendered for `tab_id`.
    pub fn mark_rendered(&mut self, tab_id: u64, mutation_seq: u64) {
        if let Some(entry) = self.tabs.get_mut(&tab_id) {
            entry.last_mutation_seq = mutation_seq;
        }
    }

    /// Wake `tab_id` immediately without resetting its monotonic page clock.
    pub fn wake_tab(&mut self, tab_id: u64) {
        let now = Instant::now();
        if let Some(entry) = self.tabs.get_mut(&tab_id) {
            entry.next_due_at = Some(now);
            entry.consecutive_tick_failures = 0;
        }
    }

    /// Signal cancellation for any in-flight asynchronous navigation on `tab_id`.
    ///
    /// Stops only the network phase; if the page was already handed to the renderer IPC,
    /// the IPC and host commit run to completion together.
    pub fn cancel_tab_navigation(&mut self, tab_id: u64) {
        if let Some((_, cancel_tx)) = self.in_flight_navs.remove(&tab_id) {
            let _ = cancel_tx.send(true);
        }
    }

    /// Earliest instant at which any tab has due work, or `None` when all tabs are idle.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.tabs.values().filter_map(|e| e.next_due_at).min()
    }

    /// Wait for the next completed background network/navigation event.
    pub async fn recv_bg_event(&mut self) -> Option<LiveBgEvent> {
        self.bg_rx.recv().await
    }

    /// Process a completed background network/navigation event, dropping stale or superseded
    /// results and running a real-time turn after each subresource arrival.
    pub async fn handle_bg_event(&mut self, event: LiveBgEvent) -> Vec<TabFrameUpdate> {
        let mut updates = Vec::new();
        match event {
            LiveBgEvent::SubresourcesReady {
                tab_id,
                frame_id,
                document_epoch,
            } => {
                let Ok(tab) = self.state.get_tab(tab_id).await else {
                    self.tabs.remove(&tab_id);
                    self.cancel_tab_navigation(tab_id);
                    return updates;
                };
                if tab.root_frame_id != frame_id || tab.document_epoch != document_epoch {
                    return updates;
                }
                if let Some(update) = self.run_single_tab_turn(tab_id).await {
                    updates.push(update);
                }
            }
            LiveBgEvent::NavigationReady {
                tab_id,
                req_id,
                nav,
            } => {
                if self
                    .in_flight_navs
                    .get(&tab_id)
                    .is_some_and(|(id, _)| *id == req_id)
                {
                    self.in_flight_navs.remove(&tab_id);
                }
                let Some(cmd) = nav else {
                    return updates;
                };
                let Ok(tab) = self.state.get_tab(tab_id).await else {
                    self.tabs.remove(&tab_id);
                    return updates;
                };
                if tab.root_frame_id != cmd.frame_id || tab.document_epoch != cmd.document_epoch {
                    return updates;
                }
                let now = Instant::now();
                self.tabs.insert(
                    tab_id,
                    TabClockEntry::new_document(cmd.frame_id, cmd.document_epoch, now),
                );
                updates.push(TabFrameUpdate {
                    tab_id,
                    frame_id: cmd.frame_id,
                    url: cmd.url,
                    mutation_seq: 0,
                    navigated: true,
                });
            }
        }
        updates
    }

    /// Execute one turn for every tab whose deadline is due (`<= Instant::now()`).
    pub async fn run_due_tabs(&mut self) -> Vec<TabFrameUpdate> {
        let now = Instant::now();
        let due_ids: Vec<u64> = self
            .tabs
            .iter()
            .filter_map(|(&id, e)| e.next_due_at.filter(|&t| t <= now).map(|_| id))
            .collect();
        let mut updates = Vec::new();
        for tab_id in due_ids {
            if let Some(update) = self.run_single_tab_turn(tab_id).await {
                updates.push(update);
            }
        }
        updates
    }

    fn is_foreground(&self, tab_id: u64) -> bool {
        match self.window_id {
            Some(wid) => self.state.active_tab_id(wid) == Some(tab_id),
            None => true,
        }
    }

    async fn run_single_tab_turn(&mut self, tab_id: u64) -> Option<TabFrameUpdate> {
        let Ok(tab) = self.state.get_tab(tab_id).await else {
            self.tabs.remove(&tab_id);
            self.cancel_tab_navigation(tab_id);
            return None;
        };
        let turn_started = Instant::now();
        let is_fg = self.is_foreground(tab_id);
        let raf_interval = Duration::from_millis(if is_fg {
            FOREGROUND_RAF_INTERVAL_MS
        } else {
            BACKGROUND_TAB_INTERVAL_MS
        });

        let (advance_ms, run_raf, had_raf_before) = {
            let entry = self.tabs.entry(tab_id).or_insert_with(|| {
                TabClockEntry::new_document(tab.root_frame_id, tab.document_epoch, turn_started)
            });
            if entry.frame_id != tab.root_frame_id || entry.document_epoch != tab.document_epoch {
                entry.reset_for_new_document(tab.root_frame_id, tab.document_epoch, turn_started);
            }
            let advance_ms = entry.take_elapsed_ms(turn_started);
            let run_raf = entry
                .last_raf_at
                .is_none_or(|last| turn_started >= last + raf_interval);
            let had_raf_before = entry.had_pending_raf;
            entry.next_due_at = None;
            (advance_ms, run_raf, had_raf_before)
        };

        let tick = match self
            .state
            .adapter()
            .tick_frame(tab.root_frame_id, advance_ms, run_raf)
            .await
        {
            Ok(tick) => tick,
            Err(err) => {
                eprintln!(
                    "axp-browser live loop: tick_frame(tab={tab_id}, frame={}) failed: {err}",
                    tab.root_frame_id
                );
                if let Some(entry) = self.tabs.get_mut(&tab_id) {
                    entry.consecutive_tick_failures =
                        entry.consecutive_tick_failures.saturating_add(1);
                    if entry.consecutive_tick_failures < MAX_CONSECUTIVE_TICK_FAILURES {
                        entry.next_due_at =
                            Some(turn_started + Duration::from_millis(FAILED_TICK_RETRY_MS));
                    }
                }
                return None;
            }
        };

        let changed = if let Some(entry) = self.tabs.get_mut(&tab_id) {
            entry.consecutive_tick_failures = 0;
            if run_raf && (had_raf_before || tick.pending_raf > 0) {
                entry.last_raf_at = Some(turn_started);
            }
            entry.had_pending_raf = tick.pending_raf > 0;
            entry.next_due_at = compute_next_due_at(turn_started, entry.last_raf_at, &tick, is_fg);
            let did_change = tick.mutation_seq != entry.last_mutation_seq;
            entry.last_mutation_seq = tick.mutation_seq;
            did_change
        } else {
            false
        };

        let mutation_seq = tick.mutation_seq;
        self.apply_tick_effects(&tab, tick).await;

        changed.then_some(TabFrameUpdate {
            tab_id,
            frame_id: tab.root_frame_id,
            url: tab.url,
            mutation_seq,
            navigated: false,
        })
    }

    async fn apply_tick_effects(
        &mut self,
        tab: &crate::server::TabRecord,
        tick: crate::adapter::FrameTickResult,
    ) {
        if !tick.cancelled_fetch_ids.is_empty() {
            self.abort_tab_fetch_ids(tab.tab_id, &tick.cancelled_fetch_ids);
            self.state
                .adapter()
                .cancel_fetches(tab.root_frame_id, &tick.cancelled_fetch_ids)
                .await;
        }
        if !tick.realtime_commands.is_empty() {
            self.ws_registry
                .handle_commands(
                    &self.state,
                    tab.tab_id,
                    tab.root_frame_id,
                    self.state.default_profile_id(),
                    &tab.url,
                    tick.realtime_commands,
                )
                .await;
        }
        if !tick.pending_subresources.is_empty() {
            self.spawn_subresources(
                tab.tab_id,
                tab.root_frame_id,
                tab.document_epoch,
                &tab.url,
                tick.pending_subresources,
            );
        }
        if let Some(url) = tick.navigate_url {
            self.spawn_script_navigation(
                tab.tab_id,
                tab.root_frame_id,
                tab.document_epoch,
                url,
                tick.navigate_replace,
            );
        }
    }

    fn abort_tab_fetch_ids(&mut self, tab_id: u64, request_ids: &[u64]) {
        if let Ok(mut guard) = self.in_flight_fetches.lock()
            && let Some(map) = guard.get_mut(&tab_id)
        {
            for &id in request_ids {
                if let Some(handle) = map.remove(&id) {
                    handle.abort();
                }
            }
            if map.is_empty() {
                guard.remove(&tab_id);
            }
        }
    }

    fn abort_tab_fetches(&mut self, tab_id: u64) {
        if let Ok(mut guard) = self.in_flight_fetches.lock()
            && let Some(map) = guard.remove(&tab_id)
        {
            for handle in map.into_values() {
                handle.abort();
            }
        }
        self.tab_fetch_limits.remove(&tab_id);
    }

    /// Return the number of currently tracked in-flight fetch handles across all tabs.
    #[must_use]
    pub fn in_flight_fetch_entries(&self) -> usize {
        self.in_flight_fetches
            .lock()
            .map(|g| g.values().map(HashMap::len).sum())
            .unwrap_or(0)
    }

    fn spawn_subresources(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        document_epoch: u64,
        base_url: &str,
        hints: Vec<WireSubresourceHint>,
    ) {
        let mut ordered = Vec::new();
        let mut fetches = Vec::new();
        for hint in hints {
            if hint.kind == WireSubresourceKind::Fetch {
                fetches.push(hint);
            } else {
                ordered.push(hint);
            }
        }
        if !ordered.is_empty() {
            let host_key = crate::socket_adapter::host_key_for_url(base_url, &ordered[0].raw_url);
            self.spawn_subresource_batch(
                tab_id,
                frame_id,
                document_epoch,
                &host_key,
                None,
                ordered,
            );
        }
        for fetch_hint in fetches {
            let host_key = crate::socket_adapter::host_key_for_url(base_url, &fetch_hint.raw_url);
            let req_id = fetch_hint.request_id;
            self.spawn_subresource_batch(
                tab_id,
                frame_id,
                document_epoch,
                &host_key,
                req_id,
                vec![fetch_hint],
            );
        }
    }

    fn spawn_subresource_batch(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        document_epoch: u64,
        host_key: &str,
        request_id: Option<u64>,
        batch: Vec<WireSubresourceHint>,
    ) {
        let (host_sem, tab_sem) = self
            .tab_fetch_limits
            .entry(tab_id)
            .or_default()
            .permits_for_host(host_key);
        let key = request_id.unwrap_or_else(|| {
            self.next_synth_fetch_key = self.next_synth_fetch_key.wrapping_add(1);
            self.next_synth_fetch_key
        });
        let state = Arc::clone(&self.state);
        let tx = self.bg_tx.clone();
        let in_flight = Arc::clone(&self.in_flight_fetches);
        let handle = tokio::spawn(async move {
            let _permits = crate::socket_adapter::acquire_fetch_permits(host_sem, tab_sem).await;
            if let Err(err) = state
                .adapter()
                .fetch_and_push_subresources(frame_id, batch)
                .await
            {
                eprintln!(
                    "axp-browser live loop: subresource push(tab={tab_id}, frame={frame_id}) failed: {err}"
                );
            }
            if let Ok(mut guard) = in_flight.lock()
                && let Some(map) = guard.get_mut(&tab_id)
            {
                map.remove(&key);
                if map.is_empty() {
                    guard.remove(&tab_id);
                }
            }
            let _ = tx.send(LiveBgEvent::SubresourcesReady {
                tab_id,
                frame_id,
                document_epoch,
            });
        });
        if !handle.is_finished()
            && let Ok(mut guard) = self.in_flight_fetches.lock()
        {
            guard
                .entry(tab_id)
                .or_default()
                .insert(key, handle.abort_handle());
        }
    }

    fn register_nav_cancel(&mut self, tab_id: u64, req_id: u64, cancel_tx: watch::Sender<bool>) {
        if let Some((_, prev_tx)) = self.in_flight_navs.insert(tab_id, (req_id, cancel_tx)) {
            let _ = prev_tx.send(true);
        }
    }

    fn next_req_id(&mut self) -> u64 {
        self.next_nav_req_id = self.next_nav_req_id.saturating_add(1);
        self.next_nav_req_id
    }

    /// Spawn a cooperatively cancellable asynchronous navigation for `tab_id`.
    ///
    /// Cancels only the network phase of any older navigation on `tab_id`; never aborts
    /// an IPC or host-commit step mid-flight.
    pub fn spawn_navigation_future<F, Fut>(&mut self, tab_id: u64, make_fut: F)
    where
        F: FnOnce(watch::Receiver<bool>) -> Fut,
        Fut: std::future::Future<Output = Option<NavCommandResult>> + Send + 'static,
    {
        let req_id = self.next_req_id();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.register_nav_cancel(tab_id, req_id, cancel_tx);
        let fut = make_fut(cancel_rx);
        let tx = self.bg_tx.clone();
        tokio::spawn(async move {
            let nav = fut.await;
            let _ = tx.send(LiveBgEvent::NavigationReady {
                tab_id,
                req_id,
                nav,
            });
        });
    }

    /// Spawn a non-blocking user-initiated navigation (link click or address bar) for `tab_id`.
    /// Cancels only the network phase of any older navigation on the same tab.
    pub fn spawn_user_navigation(&mut self, tab_id: u64, url: String, replace: bool) {
        let state = Arc::clone(&self.state);
        self.spawn_navigation_future(tab_id, move |cancel| async move {
            let opts = ExecOptions::default();
            state
                .commands()
                .navigate_cancellable(&ActorContext::Human, tab_id, &url, replace, &opts, cancel)
                .await
                .unwrap_or_else(|err| {
                    eprintln!(
                        "axp-browser live loop: navigate(tab={tab_id}, url={url}) failed: {err}"
                    );
                    None
                })
        });
    }

    /// Spawn a non-blocking history navigation (`Back`, `Forward`, `Reload`) for `tab_id`.
    pub fn spawn_history_navigation(&mut self, tab_id: u64, kind: HistoryNavKind) {
        let state = Arc::clone(&self.state);
        self.spawn_navigation_future(tab_id, move |cancel| async move {
            let opts = ExecOptions::default();
            state
                .commands()
                .history_navigate_cancellable(&ActorContext::Human, tab_id, kind, &opts, cancel)
                .await
                .unwrap_or_else(|err| {
                    eprintln!(
                        "axp-browser live loop: history nav({kind:?}, tab={tab_id}) failed: {err}"
                    );
                    None
                })
        });
    }

    fn spawn_script_navigation(
        &mut self,
        tab_id: u64,
        expected_frame_id: u64,
        expected_epoch: u64,
        url: String,
        replace: bool,
    ) {
        let allowed = self
            .state
            .tab_history
            .lock()
            .ok()
            .is_some_and(|mut h| h.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS));
        if !allowed {
            return;
        }
        let state = Arc::clone(&self.state);
        self.spawn_navigation_future(tab_id, move |cancel| async move {
            match state
                .commands()
                .navigate_script_if_current_cancellable(
                    &ActorContext::System,
                    tab_id,
                    expected_frame_id,
                    expected_epoch,
                    &url,
                    replace,
                    cancel,
                )
                .await
            {
                Ok(nav) => nav,
                Err(err) => {
                    eprintln!(
                        "axp-browser live loop: script navigation(tab={tab_id}, url={url}) rejected: {err}"
                    );
                    None
                }
            }
        });
    }
}

fn compute_next_due_at(
    turn_started: Instant,
    last_raf_at: Option<Instant>,
    tick: &FrameTickResult,
    is_foreground: bool,
) -> Option<Instant> {
    let min_ms = if is_foreground {
        FOREGROUND_RAF_INTERVAL_MS
    } else {
        BACKGROUND_TAB_INTERVAL_MS
    };
    let raf = (tick.pending_raf > 0)
        .then(|| last_raf_at.unwrap_or(turn_started) + Duration::from_millis(min_ms));
    let timer = tick.next_due_ms.map(|ms| {
        let clamped = if is_foreground {
            ms
        } else {
            ms.max(BACKGROUND_TAB_INTERVAL_MS)
        };
        turn_started + Duration::from_millis(clamped)
    });
    match (raf, timer) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Spawn the shared deadline-driven live-tab loop for headless/agent `serve` sessions.
///
/// Sleeps with zero wakeups while all tabs are idle, wakes immediately on tab creation,
/// navigation, or user/agent input, and exits cleanly when `shutdown` flips to `true`.
pub fn spawn_headless_live_loop<A: EngineAdapter + 'static>(
    state: Arc<BrowserServerState<A>>,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let wake = state.commands().live_wake_handle();
        let mut scheduler = LiveTabScheduler::new(state, None);
        scheduler.sync_tabs().await;
        while !*shutdown.borrow() {
            let deadline = scheduler.next_deadline();
            tokio::select! {
                biased;
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                Some(ev) = scheduler.recv_bg_event() => {
                    let _ = scheduler.handle_bg_event(ev).await;
                }
                () = async {
                    match wake.as_ref() {
                        Some(n) => n.notified().await,
                        None => std::future::pending().await,
                    }
                } => {
                    scheduler.sync_tabs().await;
                    let _ = scheduler.run_due_tabs().await;
                }
                () = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let _ = scheduler.run_due_tabs().await;
                }
            }
        }
    })
}
