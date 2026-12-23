//! Host-mediated `fill_secret`, `upload_file`, and same-frame `drag_and_drop` resolution.

use std::io::Read as _;

use axp_browser_ipc::{MAX_UPLOAD_FILE_BYTES, WireActionOp};
use axp_browser_proto::OpaqueRefPayload;
use axp_core::Error as AxpError;
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::schemas::{invalid_params, map_host_err, require_str};
use crate::server::refs::decode_hex_opaque_ref;
use crate::server::state::{BrowserServerState, TabRecord};

/// Redacted detail message recorded in responses and receipts for a succeeded `fill_secret`.
pub(super) const REDACTED_SECRET_DETAIL: &str = "secret filled";

/// Redacted detail message recorded in responses and receipts for a failed `fill_secret`.
pub(super) const REDACTED_SECRET_FAILED_DETAIL: &str = "secret fill failed";

/// Resolve a `browser.act` operation against the verified source `OpaqueRef` payload.
///
/// Returns `(op, is_secret_fill)`. When `is_secret_fill` is `true`, callers must redact
/// both the response `detail` and durable `ActionReceipt.reason`.
pub(super) async fn resolve_act_op<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    source_payload: &OpaqueRefPayload,
    params: &Value,
) -> Result<(WireActionOp, bool), AxpError> {
    match require_str(params, "action")? {
        "drag_and_drop" => {
            let target_hex = require_str(params, "target_opaque_ref")?;
            let op = resolve_drag_and_drop(state, source_payload, target_hex)?;
            Ok((op, false))
        }
        "fill_secret" => {
            let entry_id = require_str(params, "vault_entry_id")?;
            let secret = resolve_fill_secret(state, tab, source_payload, entry_id)?;
            Ok((
                WireActionOp::InputText {
                    text: secret.to_string(),
                },
                true,
            ))
        }
        "upload_file" => {
            let transfer_id = require_str(params, "transfer_id")?;
            let op = resolve_upload_file(state, tab, transfer_id).await?;
            Ok((op, false))
        }
        _ => {
            let op = crate::server::provider::action_parse::parse_action_op(params)?;
            Ok((op, false))
        }
    }
}

/// Resolve a `browser.batch` step operation against the verified source `OpaqueRef` payload.
///
/// Supports `drag_and_drop` and `fill_secret` alongside standard batch actions.
pub(super) fn resolve_batch_act_op<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    source_payload: &OpaqueRefPayload,
    item: &Value,
) -> Result<(WireActionOp, bool), AxpError> {
    match require_str(item, "action")? {
        "drag_and_drop" => {
            let target_hex = require_str(item, "target_opaque_ref")?;
            let op = resolve_drag_and_drop(state, source_payload, target_hex)?;
            Ok((op, false))
        }
        "fill_secret" => {
            let entry_id = require_str(item, "vault_entry_id")?;
            let secret = resolve_fill_secret(state, tab, source_payload, entry_id)?;
            Ok((
                WireActionOp::InputText {
                    text: secret.to_string(),
                },
                true,
            ))
        }
        _ => {
            let op = crate::server::provider::action_parse::parse_batch_action(item)?;
            Ok((op, false))
        }
    }
}

async fn resolve_upload_file<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    transfer_id: &str,
) -> Result<WireActionOp, AxpError> {
    if transfer_id.is_empty() || transfer_id.len() > 128 {
        return Err(invalid_params("field `transfer_id` must be 1..=128 bytes"));
    }
    let (filename, file) = state
        .take_approved_upload_with_name(&tab.profile_id, transfer_id)
        .await
        .ok_or_else(|| {
            invalid_params("transfer_id not found or does not belong to target profile")
        })?;
    let mut bytes = Vec::new();
    let max_read = (MAX_UPLOAD_FILE_BYTES as u64).saturating_add(1);
    file.take(max_read)
        .read_to_end(&mut bytes)
        .map_err(|err| AxpError::ExecutionFailed {
            reason: format!("failed reading approved upload descriptor: {err}"),
        })?;
    if bytes.len() > MAX_UPLOAD_FILE_BYTES {
        return Err(invalid_params(format!(
            "approved upload exceeds MAX_UPLOAD_FILE_BYTES ({MAX_UPLOAD_FILE_BYTES})"
        )));
    }
    Ok(WireActionOp::UploadFile { filename, bytes })
}

fn resolve_drag_and_drop<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    source: &OpaqueRefPayload,
    target_hex: &str,
) -> Result<WireActionOp, AxpError> {
    let target_token = decode_hex_opaque_ref(target_hex).map_err(map_host_err)?;
    let target = target_token
        .open(state.session_key())
        .map_err(|err| invalid_params(format!("invalid target_opaque_ref signature: {err}")))?;
    if target.session_id != state.session_id() {
        return Err(invalid_params(
            "target_opaque_ref belongs to a different session",
        ));
    }
    if target.tab_id != source.tab_id
        || target.frame_id != source.frame_id
        || target.origin_id != source.origin_id
        || target.document_epoch != source.document_epoch
    {
        return Err(invalid_params(
            "target_opaque_ref must match source tab, frame, origin, and document_epoch",
        ));
    }
    Ok(WireActionOp::DragAndDrop {
        target_slot_index: target.slot_index,
        target_slot_generation: target.slot_generation,
    })
}

fn resolve_fill_secret<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    payload: &OpaqueRefPayload,
    vault_entry_id: &str,
) -> Result<Zeroizing<String>, AxpError> {
    if vault_entry_id.is_empty() || vault_entry_id.len() > 256 {
        return Err(invalid_params(
            "field `vault_entry_id` must be 1..=256 bytes",
        ));
    }
    let Some(vault) = state.subsystems().vault().map_err(map_host_err)? else {
        return Err(AxpError::ExecutionFailed {
            reason: "credential vault is locked or unavailable".to_owned(),
        });
    };
    let site_origin = state
        .frame_site_origin(payload.frame_id, &tab.profile_id)
        .map_err(map_host_err)?;
    let parsed = Url::parse(&site_origin)
        .map_err(|err| invalid_params(format!("invalid frame origin for secret fill: {err}")))?;
    let is_secure = is_secure_origin(&parsed);
    if !is_secure {
        return Err(AxpError::ExecutionFailed {
            reason: "secret fill rejected on non-HTTPS origin".to_owned(),
        });
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| invalid_params("frame origin missing host for secret fill"))?;
    let scheme = parsed.scheme();
    let exact_origin = match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let secret = vault
        .get_for_fill(
            &tab.profile_id,
            &exact_origin,
            vault_entry_id,
            is_secure,
            payload.document_epoch,
            tab.document_epoch,
        )
        .map_err(|err| match err {
            HostError::InvalidParams(reason) => AxpError::InvalidParams { reason },
            other => AxpError::ExecutionFailed {
                reason: other.to_string(),
            },
        })?
        .ok_or_else(|| invalid_params("vault entry not found for origin"))?;
    Ok(Zeroizing::new(secret.password.clone()))
}

fn is_secure_origin(parsed: &Url) -> bool {
    if parsed.scheme() == "https" {
        return true;
    }
    if parsed.scheme() == "http" {
        return match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            None => false,
        };
    }
    false
}
