//! Bounded ring-backed idempotency store for authoritative browser commands.

use std::collections::{HashMap, VecDeque};

use axp_browser_net::sha256_hex;
use serde_json::Value;

use crate::error::HostError;

/// Maximum number of command idempotency entries retained in memory.
pub const COMMAND_IDEMPOTENCY_CAPACITY: usize = 1024;

#[derive(Debug, Clone)]
struct IdempotencyEntry {
    digest_hex: String,
    outcome: Value,
}

/// Bounded FIFO ring storing serialized command outcomes keyed by `idempotency_key`
/// and verified against a canonical SHA-256 request digest.
#[derive(Debug, Default)]
pub struct CommandIdempotencyStore {
    order: VecDeque<String>,
    entries: HashMap<String, IdempotencyEntry>,
}

impl CommandIdempotencyStore {
    /// Compute the canonical SHA-256 hex digest for a command name and JSON request payload.
    #[must_use]
    pub fn canonical_request_digest(command: &str, payload: &Value) -> String {
        let preimage = format!("{command}\0{payload}");
        sha256_hex(preimage.as_bytes())
    }

    /// Look up a prior outcome for `key`, rejecting mismatches against `digest_hex`.
    pub fn lookup(&self, key: &str, digest_hex: &str) -> Result<Option<&Value>, HostError> {
        let Some(entry) = self.entries.get(key) else {
            return Ok(None);
        };
        if entry.digest_hex != digest_hex {
            return Err(HostError::InvalidParams(format!(
                "idempotency_key `{key}` was already used with a different request payload"
            )));
        }
        Ok(Some(&entry.outcome))
    }

    /// Store `outcome` under `key` and `digest_hex`, evicting the oldest entry if full.
    pub fn record(&mut self, key: String, digest_hex: String, outcome: Value) {
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= COMMAND_IDEMPOTENCY_CAPACITY {
                if let Some(evicted) = self.order.pop_front() {
                    self.entries.remove(&evicted);
                } else {
                    break;
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(
            key,
            IdempotencyEntry {
                digest_hex,
                outcome,
            },
        );
    }

    /// Return the number of retained idempotency entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when no idempotency entries are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
