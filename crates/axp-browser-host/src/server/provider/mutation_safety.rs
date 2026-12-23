//! Shared mutation-safety parameter helpers (`dry_run`, `expected_revision`, `idempotency_key`).

use axp_core::Error as AxpError;
use serde_json::Value;

use crate::server::provider::schemas::{invalid_params, optional_str, optional_u64};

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
