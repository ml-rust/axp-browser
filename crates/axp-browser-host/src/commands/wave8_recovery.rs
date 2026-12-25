//! Authoritative Wave 8 recovery commands backed by [`crate::crash_store::CrashStore`]
//! and [`crate::receipts::ReceiptLedger`].

use axp_browser_proto::{ActionReceipt, CrashKind, CrashReport};
use serde::{Deserialize, Serialize};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::wave8::unix_now_ms;
use crate::error::HostError;

/// Canonical state URI exposing live crash store and action receipt recovery status.
pub(crate) const RECOVERY_URI: &str = "state://browser/recovery";

/// Snapshot of durable action receipts inspected from [`crate::receipts::ReceiptLedger`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptsInspection {
    /// All durable action receipts sorted newest-first.
    pub receipts: Vec<ActionReceipt>,
    /// Total number of durable receipts returned.
    pub total_count: usize,
    /// Number of receipts currently retained in the bounded hot cache.
    pub hot_cache_len: usize,
    /// Highest evicted sequence watermark persisted in the ledger.
    pub evicted_watermark: u64,
}

/// Outcome returned by [`BrowserCommandService::clear_crashes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearCrashesResult {
    /// Number of crash reports removed (`0` on `dry_run`).
    pub cleared_count: usize,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Persist a structured crash report into [`crate::crash_store::CrashStore`].
    pub fn record_crash(
        &self,
        report_id: Option<&str>,
        kind: CrashKind,
        message: &str,
        url: Option<&str>,
        opts: &ExecOptions,
    ) -> Result<CrashReport, HostError> {
        self.check_expected_revision(opts)?;
        if message.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "crash report `message` must not be empty".to_owned(),
            ));
        }
        let now_ms = unix_now_ms();
        let report = CrashReport {
            report_id: report_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("crash-{now_ms}")),
            timestamp_ms: now_ms,
            kind,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            message: message.to_owned(),
            renderer_slot: None,
            sanitized_url: url.map(str::to_owned),
        };
        if opts.dry_run {
            return Ok(report);
        }
        self.state.crash_store().write(&report)?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(RECOVERY_URI, rev);
        Ok(report)
    }

    /// List persisted crash reports from [`crate::crash_store::CrashStore`].
    pub fn list_crashes(&self) -> Result<Vec<CrashReport>, HostError> {
        self.state.crash_store().list()
    }

    /// Inspect persisted durable action receipts from [`crate::receipts::ReceiptLedger`].
    pub fn inspect_receipts(&self) -> Result<ReceiptsInspection, HostError> {
        let ledger = self.state.receipts();
        let receipts = ledger.list_all()?;
        Ok(ReceiptsInspection {
            total_count: receipts.len(),
            hot_cache_len: ledger.hot_cache_len(),
            evicted_watermark: ledger.evicted_watermark(),
            receipts,
        })
    }

    /// Remove all persisted crash reports from [`crate::crash_store::CrashStore`].
    pub fn clear_crashes(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<ClearCrashesResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = "recovery:clear_crashes".to_owned();
        if let Some(replayed) = self.lookup_idempotency::<ClearCrashesResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(ClearCrashesResult {
                cleared_count: 0,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let existing = self.state.crash_store().list()?;
        let rev = if existing.is_empty() {
            self.state.revision()
        } else {
            self.state.crash_store().clear()?;
            let rev = self.state.next_rev();
            self.state.notify_state_changed(RECOVERY_URI, rev);
            rev
        };
        let result = ClearCrashesResult {
            cleared_count: existing.len(),
            revision: rev,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }
}
