//! Consolidated integration smoke tests for `axp-browser-sandbox`.

use axp_browser_sandbox::{KERNEL_SETUP_ORDER, SandboxProfile, SandboxStage};

#[test]
fn sandbox_profile_enforces_kernel_order() {
    let profile = SandboxProfile::default();
    assert_eq!(profile.stages(), KERNEL_SETUP_ORDER);
    assert_eq!(profile.stages().len(), 6);
    assert_eq!(profile.stages()[5], SandboxStage::InstallSeccomp);
    if cfg!(target_os = "linux") {
        assert!(profile.check().is_ok());
    }
}
