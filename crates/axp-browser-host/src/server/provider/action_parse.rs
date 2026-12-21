//! Shared action parameter parsing and untrusted-web dialog JSON formatting
//! for `browser.act` and `browser.batch`.

use axp_browser_ipc::{WireActionOp, WireDialogEvent, WireDialogKind};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::server::provider::schemas::{invalid_params, require_str};

const SUPPORTED_ACTIONS: &str = "activate, focus, input_text, scroll, hover, double_click, right_click, select_option, key_down, or set_date";

/// Parse a `WireActionOp` from `browser.act` parameters.
pub(super) fn parse_action_op(params: &Value) -> Result<WireActionOp, AxpError> {
    parse_action_op_with_text_field(params, "text", "action")
}

/// Parse a `WireActionOp` from a `browser.batch` step object.
pub(super) fn parse_batch_action(item: &Value) -> Result<WireActionOp, AxpError> {
    parse_action_op_with_text_field(item, "payload", "batch action")
}

fn parse_action_op_with_text_field(
    params: &Value,
    text_field: &str,
    label: &str,
) -> Result<WireActionOp, AxpError> {
    match require_str(params, "action")? {
        "activate" => Ok(WireActionOp::Activate),
        "focus" => Ok(WireActionOp::Focus),
        "hover" => Ok(WireActionOp::Hover),
        "double_click" => Ok(WireActionOp::DoubleClick),
        "right_click" => Ok(WireActionOp::RightClick),
        "input_text" => {
            let text = require_str(params, text_field)?.to_owned();
            let clear_first = optional_bool(params, "clear_first")?;
            let submit_enter = optional_bool(params, "submit_enter")?;
            if clear_first || submit_enter {
                Ok(WireActionOp::InputTextOpts {
                    text,
                    clear_first,
                    submit_enter,
                })
            } else {
                Ok(WireActionOp::InputText { text })
            }
        }
        "set_date" => {
            let value = match params.get("value") {
                Some(_) => require_str(params, "value")?,
                None if text_field == "payload" => require_str(params, "payload")?,
                None => return Err(invalid_params("missing required field `value`")),
            };
            Ok(WireActionOp::SetDate {
                value: value.to_owned(),
            })
        }
        "select_option" => {
            let value = match params.get("value") {
                Some(_) => require_str(params, "value")?,
                None if text_field == "payload" => require_str(params, "payload")?,
                None => return Err(invalid_params("missing required field `value`")),
            };
            Ok(WireActionOp::SelectOption {
                value: value.to_owned(),
            })
        }
        "key_down" => {
            let key = match params.get("key") {
                Some(_) => require_str(params, "key")?,
                None if text_field == "payload" => require_str(params, "payload")?,
                None => return Err(invalid_params("missing required field `key`")),
            };
            if key.is_empty() || key.len() > 64 {
                return Err(invalid_params("field `key` must be 1..=64 bytes"));
            }
            Ok(WireActionOp::KeyDown {
                key: key.to_owned(),
            })
        }
        "scroll" => Ok(WireActionOp::Scroll {
            dx: parse_finite_f32(params, "dx")?,
            dy: parse_finite_f32(params, "dy")?,
        }),
        other => Err(invalid_params(format!(
            "unsupported {label} `{other}`; expected {SUPPORTED_ACTIONS}"
        ))),
    }
}

fn optional_bool(params: &Value, field: &str) -> Result<bool, AxpError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(invalid_params(format!("field `{field}` must be a boolean"))),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn parse_finite_f32(params: &Value, field: &str) -> Result<f32, AxpError> {
    let raw = match params.get(field) {
        None | Some(Value::Null) => 0.0,
        Some(v) => v
            .as_f64()
            .ok_or_else(|| invalid_params(format!("field `{field}` must be a finite number")))?,
    };
    if !raw.is_finite() {
        return Err(invalid_params(format!(
            "field `{field}` must be a finite number"
        )));
    }
    let val = raw as f32;
    if !val.is_finite() {
        return Err(invalid_params(format!(
            "field `{field}` overflows finite f32 range"
        )));
    }
    Ok(val)
}

/// Attach recorded JS dialogs (tagged `content_trust: "untrusted_web"`) to an act JSON object.
pub(super) fn attach_dialogs_json(payload: &mut Value, dialogs: &[WireDialogEvent]) {
    if dialogs.is_empty() {
        return;
    }
    let encoded: Vec<Value> = dialogs
        .iter()
        .map(|d| {
            let kind = match d.kind {
                WireDialogKind::Alert => "alert",
                WireDialogKind::Confirm => "confirm",
                WireDialogKind::Prompt => "prompt",
            };
            json!({
                "kind": kind,
                "message": d.message,
                "default_value": d.default_value,
                "accepted": d.accepted,
                "content_trust": "untrusted_web",
            })
        })
        .collect();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("dialogs".to_owned(), Value::Array(encoded));
    }
}
