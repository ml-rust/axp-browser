//! Alternative pure-Rust ECMAScript execution backend powered by `ecmar`.

use ecmar::{Realm, VmConfig, VmStats};

use crate::error::CoreEngineError;

/// Selectable JavaScript execution engine for core renderer evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JsEngineKind {
    /// Legacy alias for the default `ecmar` DOM-bridged runtime.
    #[default]
    Boa,
    /// Standalone pure-Rust `ecmar` VM with hidden classes, inline caches, and Tier-1 optimizer.
    Ecmar,
}

/// Result and VM telemetry returned by [`eval_with_ecmar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcmarEvalReport {
    /// Formatted ECMAScript string representation of the completion value.
    pub value: String,
    /// Accumulated VM telemetry (`tier1_compilations`, `ic_hits`, `gc_runs`, `instructions_executed`).
    pub stats: VmStats,
}

/// Evaluate `script` inside an isolated `ecmar::Realm` bounded by `max_heap_bytes` and `fuel`.
pub fn eval_with_ecmar(
    script: &str,
    max_heap_bytes: usize,
    fuel: u64,
) -> Result<EcmarEvalReport, CoreEngineError> {
    if max_heap_bytes == 0 {
        return Err(CoreEngineError::Script(
            "ecmar max_heap_bytes must be greater than 0".to_owned(),
        ));
    }
    if fuel == 0 {
        return Err(CoreEngineError::Script(
            "ecmar fuel must be greater than 0".to_owned(),
        ));
    }
    let config = VmConfig {
        max_heap_bytes,
        fuel,
        ..VmConfig::default()
    };
    let mut realm = Realm::with_config(config)
        .map_err(|err| CoreEngineError::Script(format!("ecmar realm init failed: {err}")))?;
    let val = realm
        .eval(script)
        .map_err(|err| CoreEngineError::Script(format!("ecmar eval failed: {err}")))?;
    realm
        .drain_microtasks()
        .map_err(|err| CoreEngineError::Script(format!("ecmar microtask error: {err}")))?;
    let value = realm.format_value(val);
    let stats = realm.stats();
    Ok(EcmarEvalReport { value, stats })
}
