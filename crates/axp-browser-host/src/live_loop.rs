//! Deadline-driven, non-blocking live-tab event-loop scheduler shared by
//! desktop sessions and headless/agent `serve` sessions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};
use tokio::sync::{mpsc, watch};

use crate::adapter::{EngineAdapter, FrameTickResult};
use crate::commands::{ActorContext, ExecOptions, NavCommandResult};
use crate::server::BrowserServerState;

/// Maximum consecutive script-initiated redirects allowed per tab without user input.
const MAX_SCRIPT_REDIRECTS: usize = 20;
/// Retry delay after a failed `tick_frame` call.
const FAILED_TICK_RETRY_MS: u64 = 1_000;
/// Stop automatic retries after this many consecutive tick failures.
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
        /// Optional in-flight fetch dedup key to release upon completion.
        fetch_key: Option<(String, String)>,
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

    /// Compute real elapsed milliseconds since `last_turn_started`, preserving the sub-ms
    /// nanosecond remainder for the next turn so short turns never lose page time.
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

/// Deadline-driven, zero-polling event-loop scheduler for all open tabs.
///
/// - Tracks one monotonic real-time clock per tab with sub-millisecond remainder preservation.
/// - Enforces the 16 ms `requestAnimationFrame` cadence (1 s for background tabs) on every turn,
///   including turns triggered by input or network delivery.
/// - Dispatches each `fetch()` independently in its own task while preserving order for scripts,
///   and runs all navigations asynchronously with per-tab superseding cancellation.
/// - Retries failed ticks after 1 s up to 5 consecutive failures.
pub struct LiveTabScheduler<A: EngineAdapter + 'static> {
    state: Arc<BrowserServerState<A>>,
    window_id: Option<u64>,
    active_tab_id: Option<u64>,
    tabs: HashMap<u64, TabClockEntry>,
    in_flight_navs: HashMap<u64, (u64, tokio::task::JoinHandle<()>)>,
    in_flight_fetches: HashSet<(u64, u64, String, String)>,
    next_nav_req_id: u64,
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
            in_flight_fetches: HashSet::new(),
            next_nav_req_id: 0,
            bg_tx,
            bg_rx,
        }
    }

    /// Synchronize tracked tabs with `state`, adding new tabs, pruning closed ones
    /// (aborting their in-flight navigations), and making a newly foregrounded tab due at once.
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
                    entry.reset_for_new_document(tab.frame_id, tab.document_epoch, now);
                }
                None => {
                    self.tabs.insert(
                        tab.tab_id,
                        TabClockEntry::new_document(tab.frame_id, tab.document_epoch, now),
                    );
                }
            }
        }
        let closed: Vec<u64> = self
            .tabs
            .keys()
            .copied()
            .filter(|id| !live_ids.contains(id))
            .collect();
        for id in closed {
            self.tabs.remove(&id);
            self.cancel_tab_navigation(id);
            self.in_flight_fetches.retain(|(tid, _, _, _)| *tid != id);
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

    /// Cancel any in-flight asynchronous navigation for `tab_id`.
    pub fn cancel_tab_navigation(&mut self, tab_id: u64) {
        if let Some((_, handle)) = self.in_flight_navs.remove(&tab_id) {
            handle.abort();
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
                fetch_key,
            } => {
                if let Some((method, raw_url)) = fetch_key {
                    self.in_flight_fetches
                        .remove(&(tab_id, document_epoch, method, raw_url));
                }
                let Ok(tab) = self.state.get_tab(tab_id).await else {
                    self.tabs.remove(&tab_id);
                    self.cancel_tab_navigation(tab_id);
                    self.in_flight_fetches
                        .retain(|(tid, _, _, _)| *tid != tab_id);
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
                let is_current = self
                    .in_flight_navs
                    .get(&tab_id)
                    .is_some_and(|&(id, _)| id == req_id);
                if !is_current {
                    return updates;
                }
                self.in_flight_navs.remove(&tab_id);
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

        if !tick.pending_subresources.is_empty() {
            self.spawn_subresources(
                tab_id,
                tab.root_frame_id,
                tab.document_epoch,
                tick.pending_subresources,
            );
        }
        if let Some(url) = tick.navigate_url {
            self.spawn_script_navigation(
                tab_id,
                tab.root_frame_id,
                tab.document_epoch,
                url,
                tick.navigate_replace,
            );
        }

        changed.then_some(TabFrameUpdate {
            tab_id,
            frame_id: tab.root_frame_id,
            url: tab.url,
            mutation_seq: tick.mutation_seq,
            navigated: false,
        })
    }

    fn spawn_subresources(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        document_epoch: u64,
        hints: Vec<WireSubresourceHint>,
    ) {
        let mut ordered = Vec::new();
        let mut fetches = Vec::new();
        for hint in hints {
            if hint.kind == WireSubresourceKind::Fetch {
                let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
                let key = (tab_id, document_epoch, method.clone(), hint.raw_url.clone());
                if self.in_flight_fetches.insert(key) {
                    fetches.push((hint, (method,)));
                }
            } else {
                ordered.push(hint);
            }
        }
        if !ordered.is_empty() {
            self.spawn_subresource_batch(tab_id, frame_id, document_epoch, ordered, None);
        }
        for (fetch_hint, (method,)) in fetches {
            let fetch_key = Some((method, fetch_hint.raw_url.clone()));
            self.spawn_subresource_batch(
                tab_id,
                frame_id,
                document_epoch,
                vec![fetch_hint],
                fetch_key,
            );
        }
    }

    fn spawn_subresource_batch(
        &self,
        tab_id: u64,
        frame_id: u64,
        document_epoch: u64,
        batch: Vec<WireSubresourceHint>,
        fetch_key: Option<(String, String)>,
    ) {
        let state = Arc::clone(&self.state);
        let tx = self.bg_tx.clone();
        tokio::spawn(async move {
            if let Err(err) = state
                .adapter()
                .fetch_and_push_subresources(frame_id, batch)
                .await
            {
                eprintln!(
                    "axp-browser live loop: subresource push(tab={tab_id}, frame={frame_id}) failed: {err}"
                );
            }
            let _ = tx.send(LiveBgEvent::SubresourcesReady {
                tab_id,
                frame_id,
                document_epoch,
                fetch_key,
            });
        });
    }

    fn register_nav_task(&mut self, tab_id: u64, req_id: u64, handle: tokio::task::JoinHandle<()>) {
        if let Some((_, prev)) = self.in_flight_navs.insert(tab_id, (req_id, handle)) {
            prev.abort();
        }
    }

    fn next_req_id(&mut self) -> u64 {
        self.next_nav_req_id = self.next_nav_req_id.saturating_add(1);
        self.next_nav_req_id
    }

    /// Spawn an arbitrary asynchronous navigation future for `tab_id`, aborting any older
    /// in-flight navigation for the same tab and delivering its result via [`LiveBgEvent::NavigationReady`].
    pub fn spawn_navigation_future<F>(&mut self, tab_id: u64, fut: F)
    where
        F: std::future::Future<Output = Option<NavCommandResult>> + Send + 'static,
    {
        let req_id = self.next_req_id();
        let tx = self.bg_tx.clone();
        let handle = tokio::spawn(async move {
            let nav = fut.await;
            let _ = tx.send(LiveBgEvent::NavigationReady {
                tab_id,
                req_id,
                nav,
            });
        });
        self.register_nav_task(tab_id, req_id, handle);
    }

    /// Spawn a non-blocking user-initiated navigation (link click or address bar) for `tab_id`.
    /// Replaces and aborts any older in-flight navigation for the same tab.
    pub fn spawn_user_navigation(&mut self, tab_id: u64, url: String, replace: bool) {
        let state = Arc::clone(&self.state);
        self.spawn_navigation_future(tab_id, async move {
            let res = if replace {
                state
                    .commands()
                    .navigate_replace(&ActorContext::Human, tab_id, &url, &ExecOptions::default())
                    .await
            } else {
                state
                    .commands()
                    .navigate(&ActorContext::Human, tab_id, &url, &ExecOptions::default())
                    .await
            };
            match res {
                Ok(nav) => Some(nav),
                Err(err) => {
                    eprintln!(
                        "axp-browser live loop: navigate(tab={tab_id}, url={url}) failed: {err}"
                    );
                    None
                }
            }
        });
    }

    /// Spawn a non-blocking history navigation (`Back`, `Forward`, `Reload`) for `tab_id`.
    /// Replaces and aborts any older in-flight navigation for the same tab.
    pub fn spawn_history_navigation(&mut self, tab_id: u64, kind: HistoryNavKind) {
        let state = Arc::clone(&self.state);
        self.spawn_navigation_future(tab_id, async move {
            let opts = ExecOptions::default();
            let res = match kind {
                HistoryNavKind::Back => {
                    state
                        .commands()
                        .go_back(&ActorContext::Human, tab_id, &opts)
                        .await
                }
                HistoryNavKind::Forward => {
                    state
                        .commands()
                        .go_forward(&ActorContext::Human, tab_id, &opts)
                        .await
                }
                HistoryNavKind::Reload => {
                    state
                        .commands()
                        .reload(&ActorContext::Human, tab_id, &opts)
                        .await
                }
            };
            match res {
                Ok(nav) => Some(nav),
                Err(err) => {
                    eprintln!(
                        "axp-browser live loop: history nav({kind:?}, tab={tab_id}) failed: {err}"
                    );
                    None
                }
            }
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
        self.spawn_navigation_future(tab_id, async move {
            match state
                .commands()
                .navigate_script_if_current(
                    &ActorContext::System,
                    tab_id,
                    expected_frame_id,
                    expected_epoch,
                    &url,
                    replace,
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
    let raf_interval = Duration::from_millis(if is_foreground {
        FOREGROUND_RAF_INTERVAL_MS
    } else {
        BACKGROUND_TAB_INTERVAL_MS
    });
    let raf_deadline = if tick.pending_raf > 0 {
        Some(last_raf_at.unwrap_or(turn_started) + raf_interval)
    } else {
        None
    };
    let timer_deadline = tick.next_due_ms.map(|delay_ms| {
        let clamped_ms = if is_foreground {
            delay_ms
        } else {
            delay_ms.max(BACKGROUND_TAB_INTERVAL_MS)
        };
        turn_started + Duration::from_millis(clamped_ms)
    });
    match (raf_deadline, timer_deadline) {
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
