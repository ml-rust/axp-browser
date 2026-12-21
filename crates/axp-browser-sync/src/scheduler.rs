//! Periodic background scheduler driving [`SyncEngine`] push and pull cycles.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::backend::SyncBackend;
use crate::crypto::validate_profile_id;
use crate::engine::{SyncEngine, SyncMode};
use crate::error::SyncError;

/// Configuration for [`SyncScheduler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncSchedulerConfig {
    /// Profile identifier synchronized by this scheduler.
    pub profile_id: String,
    /// Interval between healthy sync cycles.
    pub interval: Duration,
    /// Initial retry delay after a failed sync cycle.
    pub initial_backoff: Duration,
    /// Upper bound on exponential retry backoff delay.
    pub max_backoff: Duration,
    /// Push local encrypted state after pulling remote deltas on each cycle.
    pub auto_push_on_cycle: bool,
}

impl Default for SyncSchedulerConfig {
    fn default() -> Self {
        Self {
            profile_id: "default".to_owned(),
            interval: Duration::from_secs(30),
            initial_backoff: Duration::from_secs(2),
            max_backoff: Duration::from_secs(60),
            auto_push_on_cycle: true,
        }
    }
}

impl SyncSchedulerConfig {
    /// Create a scheduler configuration for `profile_id` with default timing.
    pub fn new(profile_id: impl Into<String>) -> Self {
        Self {
            profile_id: profile_id.into(),
            ..Self::default()
        }
    }

    /// Set the interval between successful sync cycles.
    #[must_use]
    pub const fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Set initial and maximum exponential backoff delays after errors.
    #[must_use]
    pub const fn with_backoff(mut self, initial: Duration, max: Duration) -> Self {
        self.initial_backoff = initial;
        self.max_backoff = max;
        self
    }

    /// Control whether each cycle pushes local encrypted state after pulling.
    #[must_use]
    pub const fn with_auto_push(mut self, auto_push: bool) -> Self {
        self.auto_push_on_cycle = auto_push;
        self
    }

    fn validate(&self) -> Result<(), SyncError> {
        validate_profile_id(&self.profile_id)?;
        if self.interval.is_zero() {
            return Err(SyncError::Backend {
                message: "sync scheduler interval must be non-zero".to_owned(),
            });
        }
        if self.initial_backoff.is_zero() || self.max_backoff < self.initial_backoff {
            return Err(SyncError::Backend {
                message: "sync scheduler backoff must satisfy 0 < initial <= max".to_owned(),
            });
        }
        Ok(())
    }
}

/// Cumulative counters and error status reported by [`SyncScheduler`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncCycleReport {
    /// Total encrypted segments pushed across completed cycles.
    pub pushed_deltas: u64,
    /// Total encrypted segments pulled and merged across completed cycles.
    pub pulled_deltas: u64,
    /// Total cycles executed by the scheduler.
    pub cycle_count: u64,
    /// Most recent cycle error message, cleared after a successful cycle.
    pub last_error: Option<String>,
}

/// Runs periodic encrypted [`SyncEngine`] pull/push cycles with clean shutdown.
pub struct SyncScheduler<B: SyncBackend + 'static> {
    config: SyncSchedulerConfig,
    engine: Arc<Mutex<SyncEngine<B>>>,
    report: Arc<Mutex<SyncCycleReport>>,
}

impl<B: SyncBackend + 'static> Clone for SyncScheduler<B> {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            engine: Arc::clone(&self.engine),
            report: Arc::clone(&self.report),
        }
    }
}

impl<B: SyncBackend + 'static> SyncScheduler<B> {
    /// Construct a validated scheduler bound to `engine`.
    pub fn new(
        config: SyncSchedulerConfig,
        engine: Arc<Mutex<SyncEngine<B>>>,
    ) -> Result<Self, SyncError> {
        config.validate()?;
        Ok(Self {
            config,
            engine,
            report: Arc::new(Mutex::new(SyncCycleReport::default())),
        })
    }

    /// Return the scheduler configuration.
    #[must_use]
    pub fn config(&self) -> &SyncSchedulerConfig {
        &self.config
    }

    /// Return a snapshot of the cumulative [`SyncCycleReport`].
    #[must_use]
    pub fn report(&self) -> SyncCycleReport {
        self.report
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| SyncCycleReport {
                last_error: Some("sync scheduler report lock poisoned".to_owned()),
                ..SyncCycleReport::default()
            })
    }

    /// Execute one deterministic pull/push sync cycle at timestamp `now_ms`.
    pub fn run_once(&self, now_ms: u64) -> SyncCycleReport {
        let cycle_res = self.execute_cycle(now_ms);
        let mut guard = match self.report.lock() {
            Ok(g) => g,
            Err(_) => {
                return SyncCycleReport {
                    last_error: Some("sync scheduler report lock poisoned".to_owned()),
                    ..SyncCycleReport::default()
                };
            }
        };
        guard.cycle_count = guard.cycle_count.saturating_add(1);
        match cycle_res {
            Ok((pulled, pushed)) => {
                guard.pulled_deltas = guard.pulled_deltas.saturating_add(pulled);
                guard.pushed_deltas = guard.pushed_deltas.saturating_add(pushed);
                guard.last_error = None;
            }
            Err(err) => {
                guard.last_error = Some(err.to_string());
            }
        }
        guard.clone()
    }

    /// Spawn a background Tokio task running periodic cycles until `shutdown` signals `true`.
    pub fn spawn(&self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<SyncCycleReport> {
        let scheduler = self.clone();
        tokio::spawn(async move {
            let mut backoff = scheduler.config.initial_backoff;
            loop {
                if *shutdown.borrow() {
                    break;
                }
                if scheduler.is_disabled() {
                    if shutdown.changed().await.is_err() || *shutdown.borrow() {
                        break;
                    }
                    continue;
                }
                let runner = scheduler.clone();
                let now_ms = unix_now_ms();
                let report =
                    match tokio::task::spawn_blocking(move || runner.run_once(now_ms)).await {
                        Ok(rep) => rep,
                        Err(err) => {
                            let mut fallback = scheduler.report();
                            fallback.last_error = Some(format!("sync cycle task failed: {err}"));
                            fallback
                        }
                    };
                let wait_duration = if report.last_error.is_some() {
                    let delay = backoff;
                    backoff = backoff.saturating_mul(2).min(scheduler.config.max_backoff);
                    delay
                } else {
                    backoff = scheduler.config.initial_backoff;
                    scheduler.config.interval
                };

                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(wait_duration) => {}
                }
            }
            scheduler.report()
        })
    }

    fn is_disabled(&self) -> bool {
        self.engine
            .lock()
            .is_ok_and(|engine| engine.mode() == SyncMode::Disabled)
    }

    fn execute_cycle(&self, now_ms: u64) -> Result<(u64, u64), SyncError> {
        let mut engine = self.engine.lock().map_err(|_| SyncError::Backend {
            message: "sync engine lock poisoned".to_owned(),
        })?;
        if engine.profile_id() != self.config.profile_id {
            return Err(SyncError::Backend {
                message: format!(
                    "scheduler profile `{}` does not match engine profile `{}`",
                    self.config.profile_id,
                    engine.profile_id()
                ),
            });
        }
        if engine.mode() != SyncMode::Enabled {
            return Err(SyncError::Disabled);
        }
        let pulled = engine.pull_and_merge(now_ms)?;
        let pulled_u64 = u64::try_from(pulled).unwrap_or(u64::MAX);
        let pushed_u64 = if self.config.auto_push_on_cycle {
            let _ = engine.push_delta(now_ms)?;
            1
        } else {
            0
        };
        Ok((pulled_u64, pushed_u64))
    }
}

fn unix_now_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}
