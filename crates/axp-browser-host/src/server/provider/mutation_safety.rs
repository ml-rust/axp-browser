//! Shared mutation-safety parameter helpers (`dry_run`, `expected_revision`, `idempotency_key`).

use axp_browser_net::NetError;
use axp_core::Error as AxpError;
use serde_json::Value;

use crate::error::HostError;

/// Parse an optional boolean field, rejecting non-boolean non-null values.
pub(crate) fn optional_bool(params: &Value, field: &str) -> Result<Option<bool>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a boolean"))),
    }
}

/// Reject the request with [`AxpError::RevisionConflict`] when `expected_revision` mismatches `current`.
pub(crate) fn check_expected_revision(params: &Value, current: u64) -> Result<(), AxpError> {
    if let Some(expected) = optional_u64(params, "expected_revision")?
        && expected != current
    {
        return Err(AxpError::RevisionConflict {
            expected: expected.to_string(),
            current: Some(current.to_string()),
        });
    }
    Ok(())
}

/// Resolve an operation idempotency key from `primary_field` or its alias `idempotency_key`.
///
/// Returns an `invalid_params` error if both fields are provided with different values.
pub(crate) fn resolve_idempotency_key<'a>(
    params: &'a Value,
    primary_field: &str,
) -> Result<Option<&'a str>, AxpError> {
    let primary = optional_str(params, primary_field)?;
    let alias = optional_str(params, "idempotency_key")?;
    match (primary, alias) {
        (Some(p), Some(a)) if p != a => Err(invalid_params(format!(
            "conflicting `{primary_field}` (`{p}`) and `idempotency_key` (`{a}`)"
        ))),
        (Some(p), _) => Ok(Some(p)),
        (None, Some(a)) => Ok(Some(a)),
        (None, None) => Ok(None),
    }
}

pub(crate) fn require_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, AxpError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params(format!("missing or non-string field `{field}`")))
}

pub(crate) fn optional_str<'a>(
    params: &'a Value,
    field: &str,
) -> Result<Option<&'a str>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a string"))),
    }
}

pub(crate) fn require_u64(params: &Value, field: &str) -> Result<u64, AxpError> {
    params
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params(format!("missing or non-integer field `{field}`")))
}

pub(crate) fn optional_u64(params: &Value, field: &str) -> Result<Option<u64>, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => val.as_u64().map(Some).ok_or_else(|| {
            invalid_params(format!("field `{field}` must be a non-negative integer"))
        }),
    }
}

pub(crate) fn optional_u32(params: &Value, field: &str) -> Result<Option<u32>, AxpError> {
    match optional_u64(params, field)? {
        None => Ok(None),
        Some(raw) => u32::try_from(raw)
            .map(Some)
            .map_err(|_| invalid_params(format!("field `{field}` exceeds u32::MAX"))),
    }
}

pub(crate) fn invalid_params(reason: impl Into<String>) -> AxpError {
    AxpError::InvalidParams {
        reason: reason.into(),
    }
}

pub(crate) fn map_host_err(err: HostError) -> AxpError {
    match err {
        HostError::InvalidParams(reason) | HostError::Protocol(reason) => {
            AxpError::InvalidParams { reason }
        }
        HostError::RevisionConflict { expected, actual } => AxpError::RevisionConflict {
            expected: expected.to_string(),
            current: Some(actual.to_string()),
        },
        HostError::ControlDisabled { reason, .. } => AxpError::InvalidParams { reason },
        other => AxpError::ExecutionFailed {
            reason: other.to_string(),
        },
    }
}

pub(crate) fn map_net_err(err: NetError) -> AxpError {
    match err {
        NetError::EmptyFilename
        | NetError::PathTraversal { .. }
        | NetError::SymlinkRejected { .. } => AxpError::InvalidParams {
            reason: err.to_string(),
        },
        other => AxpError::ExecutionFailed {
            reason: other.to_string(),
        },
    }
}
