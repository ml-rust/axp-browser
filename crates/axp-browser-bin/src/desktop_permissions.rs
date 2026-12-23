//! Site permission broker and prompt coordinator wiring for the live desktop host.

use std::path::Path;

use axp_browser_host::{PermissionPromptCoordinator, SitePermissionBroker};
use axp_browser_proto::ShellControlCommand;

/// Active site permission broker and pending prompt coordinator for a desktop session.
pub(crate) struct DesktopPermissions {
    /// Persistent (or in-memory) human-plane permission broker.
    pub broker: SitePermissionBroker,
    /// Coordinator tracking pending permission prompts and user responses.
    pub coordinator: PermissionPromptCoordinator,
}

/// Construct a [`DesktopPermissions`] instance backed by `<profile_dir>/permissions.redb`
/// (falling back to in-memory on `None` or error).
pub(crate) fn create_desktop_permissions(
    profile_dir: Option<&Path>,
) -> Result<DesktopPermissions, String> {
    let broker = match profile_dir {
        Some(dir) => match SitePermissionBroker::open(&dir.join("permissions.redb")) {
            Ok(broker) => broker,
            Err(err) => {
                eprintln!(
                    "axp-browser desktop: persistent permission store failed ({err}); falling back to in-memory"
                );
                SitePermissionBroker::in_memory()
                    .map_err(|mem_err| format!("permission broker init failed: {mem_err}"))?
            }
        },
        None => SitePermissionBroker::in_memory()
            .map_err(|err| format!("permission broker init failed: {err}"))?,
    };
    let coordinator = PermissionPromptCoordinator::new();
    Ok(DesktopPermissions {
        broker,
        coordinator,
    })
}

/// Dispatch site permission [`ShellControlCommand`] variants to `broker` and `coordinator`.
///
/// Returns `true` when `cmd` was a permission control command (whether it succeeded or logged an
/// error), or `false` if the caller should handle `cmd` otherwise.
pub fn handle_permission_control(
    cmd: &ShellControlCommand,
    profile_id: &str,
    broker: &SitePermissionBroker,
    coordinator: &PermissionPromptCoordinator,
) -> bool {
    let res = match cmd {
        ShellControlCommand::ApprovePermission {
            request_id,
            allow,
            persist,
            ..
        } => coordinator
            .respond(request_id, *allow, *persist, broker)
            .map(|_| ()),
        ShellControlCommand::SetSitePermission {
            top_site,
            origin,
            kind,
            decision,
            ..
        } => broker.set(profile_id, top_site, origin, *kind, *decision),
        ShellControlCommand::RevokePermission {
            top_site,
            origin,
            kind,
        } => broker
            .remove(profile_id, top_site, origin, *kind)
            .map(|_| ()),
        ShellControlCommand::ClearPermissions => broker.clear_profile(profile_id).map(|_| ()),
        _ => return false,
    };
    if let Err(err) = res {
        eprintln!("axp-browser desktop: permission command {cmd:?} failed: {err}");
    }
    true
}
