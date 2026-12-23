//! Site permission control dispatch wired directly to the host broker and prompt coordinator.

use std::sync::Mutex;

use axp_browser_host::{PermissionPromptCoordinator, SitePermissionBroker};
use axp_browser_proto::ShellControlCommand;

/// Dispatch site permission [`ShellControlCommand`] variants to the host `broker` and `coordinator`.
///
/// Returns `true` when `cmd` was a permission control command (whether it succeeded or logged an
/// error), or `false` if the caller should handle `cmd` otherwise.
pub fn handle_permission_control(
    cmd: &ShellControlCommand,
    profile_id: &str,
    broker: &Mutex<SitePermissionBroker>,
    coordinator: &PermissionPromptCoordinator,
) -> bool {
    if !matches!(
        cmd,
        ShellControlCommand::ApprovePermission { .. }
            | ShellControlCommand::SetSitePermission { .. }
            | ShellControlCommand::RevokePermission { .. }
            | ShellControlCommand::ClearPermissions
    ) {
        return false;
    }
    let Ok(broker_guard) = broker.lock() else {
        eprintln!("axp-browser desktop: permission broker mutex poisoned");
        return true;
    };
    let res = match cmd {
        ShellControlCommand::ApprovePermission {
            request_id,
            allow,
            persist,
            ..
        } => coordinator
            .respond(request_id, *allow, *persist, &broker_guard)
            .map(|_| ()),
        ShellControlCommand::SetSitePermission {
            top_site,
            origin,
            kind,
            decision,
            ..
        } => broker_guard.set(profile_id, top_site, origin, *kind, *decision),
        ShellControlCommand::RevokePermission {
            top_site,
            origin,
            kind,
        } => broker_guard
            .remove(profile_id, top_site, origin, *kind)
            .map(|_| ()),
        ShellControlCommand::ClearPermissions => broker_guard.clear_profile(profile_id).map(|_| ()),
        _ => return false,
    };
    if let Err(err) = res {
        eprintln!("axp-browser desktop: permission command {cmd:?} failed: {err}");
    }
    true
}
