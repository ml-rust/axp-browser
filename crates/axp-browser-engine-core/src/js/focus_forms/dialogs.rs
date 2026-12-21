//! Bounded recording handlers for `window.alert`, `window.confirm`, and `window.prompt`.

use std::any::Any;

use axp_browser_ipc::{WireDialogEvent, WireDialogKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_str, define_method, get_vm_data_mut, js_bool, js_null, js_str, js_undef, set_vm_data,
};

/// Maximum UTF-8 byte length kept for a recorded dialog message or prompt default.
pub const MAX_DIALOG_MESSAGE_BYTES: usize = 2_048;
/// Maximum number of dialog events retained per turn or frame queue.
pub const MAX_DIALOG_EVENTS: usize = 16;

/// Policy governing how intercepted synchronous JS dialogs resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialogPolicy {
    /// Dismiss `confirm`/`prompt` automatically (`false` / `null`).
    #[default]
    AutoDismiss,
    /// Accept `confirm`/`prompt` automatically (`true` / default value).
    AutoAccept,
}

struct DialogStore {
    policy: DialogPolicy,
    events: Vec<WireDialogEvent>,
}

impl Default for DialogStore {
    fn default() -> Self {
        Self {
            policy: DialogPolicy::AutoDismiss,
            events: Vec::new(),
        }
    }
}

impl HostData for DialogStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

fn record_dialog(
    vm: &mut Vm,
    kind: WireDialogKind,
    message: String,
    default_value: Option<String>,
) -> bool {
    let Some(store) = get_vm_data_mut::<DialogStore>(vm) else {
        return matches!(kind, WireDialogKind::Alert);
    };
    let accepted = match kind {
        WireDialogKind::Alert => true,
        WireDialogKind::Confirm | WireDialogKind::Prompt => {
            store.policy == DialogPolicy::AutoAccept
        }
    };
    if store.events.len() >= MAX_DIALOG_EVENTS {
        store.events.remove(0);
    }
    store.events.push(WireDialogEvent {
        kind,
        message: truncate_utf8(&message, MAX_DIALOG_MESSAGE_BYTES),
        default_value: default_value.map(|v| truncate_utf8(&v, MAX_DIALOG_MESSAGE_BYTES)),
        accepted,
    });
    accepted
}

fn handle_alert(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let msg = if arg(args, 0).is_undefined() {
        String::new()
    } else {
        arg_str(vm, args, 0)
    };
    let _ = record_dialog(vm, WireDialogKind::Alert, msg, None);
    Ok(js_undef())
}

fn handle_confirm(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let msg = if arg(args, 0).is_undefined() {
        String::new()
    } else {
        arg_str(vm, args, 0)
    };
    let accepted = record_dialog(vm, WireDialogKind::Confirm, msg, None);
    Ok(js_bool(accepted))
}

fn handle_prompt(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let msg = if arg(args, 0).is_undefined() {
        String::new()
    } else {
        arg_str(vm, args, 0)
    };
    let default_val = if arg(args, 1).is_undefined() {
        None
    } else {
        Some(arg_str(vm, args, 1))
    };
    let accepted = record_dialog(vm, WireDialogKind::Prompt, msg, default_val.clone());
    if accepted {
        let out = default_val.unwrap_or_default();
        js_str(vm, &truncate_utf8(&out, MAX_DIALOG_MESSAGE_BYTES))
    } else {
        Ok(js_null())
    }
}

/// Install recording `alert`, `confirm`, and `prompt` handlers on `window` and global scope.
pub(crate) fn install_dialog_handlers(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, DialogStore::default());
    define_method(vm, window, "alert", Box::new(handle_alert))?;
    vm.register_host_fn(
        "alert",
        Box::new(|vm, args| handle_alert(vm, js_undef(), args)),
    )?;
    define_method(vm, window, "confirm", Box::new(handle_confirm))?;
    vm.register_host_fn(
        "confirm",
        Box::new(|vm, args| handle_confirm(vm, js_undef(), args)),
    )?;
    define_method(vm, window, "prompt", Box::new(handle_prompt))?;
    vm.register_host_fn(
        "prompt",
        Box::new(|vm, args| handle_prompt(vm, js_undef(), args)),
    )?;
    Ok(())
}

/// Drain any recorded JS dialog events from `vm`.
pub(crate) fn drain_vm_dialogs(vm: &mut Vm) -> Vec<WireDialogEvent> {
    get_vm_data_mut::<DialogStore>(vm)
        .map(|store| std::mem::take(&mut store.events))
        .unwrap_or_default()
}
